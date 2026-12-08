//! Pane shutdown: the explicit kill command and the cross-module helpers
//! used by `worktree::remove` / `project::remove` and the reconciler.

use std::collections::HashSet;
use std::time::Duration;

use raum_tmux::TmuxError;
use tauri::{AppHandle, Manager, Runtime};

use crate::commands::agent::cleanup_harness_session;
use crate::state::{AppHandleState, SessionLifecycle};

use super::entry::{
    emit_agent_session_removed, emit_terminal_session_removed, shutdown_removed_entry,
};
use super::helpers::is_session_not_found;

#[tauri::command]
pub async fn terminal_kill<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppHandleState>,
    session_id: String,
) -> Result<(), String> {
    kill_session_interactive(&app, &state, &session_id)
}

/// A close of one session under way: set on creation, ended on drop, so
/// every exit of a close ends its mark ([`SessionLifecycle`]).
struct Closing<'a> {
    lifecycle: &'a SessionLifecycle,
    session_id: &'a str,
}

impl<'a> Closing<'a> {
    fn begin(lifecycle: &'a SessionLifecycle, session_id: &'a str) -> Self {
        lifecycle.begin_close(session_id);
        Self {
            lifecycle,
            session_id,
        }
    }
}

impl Drop for Closing<'_> {
    fn drop(&mut self) {
        self.lifecycle.end_close(self.session_id);
    }
}

/// How long a close waits for a reattach of the session in flight before it
/// goes ahead anyway. A reattach holds the session's lifecycle lock for at
/// most about 5 s (resume-target lookup, native size waits, the resume's
/// grace window); only a wedged tmux holds it longer, and then a close —
/// worktree and project removal above all — must not hang on it. Going
/// ahead may leave behind what that reattach puts back afterwards (a
/// registry entry of a killed session), which stays visible and closable.
const REATTACH_WAIT: Duration = Duration::from_secs(10);

/// Wait (bounded by [`REATTACH_WAIT`]) until no reattach of `session_id` is
/// in flight; the guard keeps the next one out while the close finishes.
async fn quiet_session<'a>(
    lock: &'a tokio::sync::Mutex<()>,
    session_id: &str,
) -> Option<tokio::sync::MutexGuard<'a, ()>> {
    if let Ok(guard) = tokio::time::timeout(REATTACH_WAIT, lock.lock()).await {
        return Some(guard);
    }
    tracing::warn!(
        session_id = %session_id,
        "close: a reattach of the session is still running after {REATTACH_WAIT:?}; closing anyway"
    );
    None
}

/// Take `session_id` out of raum: its registry entry or ghost (bridge
/// shut down, death monitor aborted so it cannot fire a spurious
/// process-exited), its runtime state and tracked row. Emits the two
/// removal events when `always_emit`, or when the registry still knew the
/// session. Touches neither tmux nor the snapshot ([`delete_snapshot`]).
fn detach_session<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppHandleState,
    session_id: &str,
    always_emit: bool,
) -> Result<(), String> {
    let (known, removed) = {
        let mut reg = state
            .terminals
            .lock()
            .map_err(|e| format!("terminals lock: {e}"))?;
        (reg.item(session_id).is_some(), reg.remove(session_id))
    };
    if let Some(entry) = removed {
        shutdown_removed_entry(entry, true);
    }
    cleanup_harness_session(state, session_id);
    if always_emit || known {
        emit_terminal_session_removed(app, session_id);
        emit_agent_session_removed(app, session_id);
    }
    Ok(())
}

/// Delete the session's reboot snapshot, after a snapshot write already in
/// flight for it (`native_term::delete_snapshot`; blocking pool). Call it
/// once the session is detached, so no later write starts.
pub(super) async fn delete_snapshot(session_id: &str) {
    let id = session_id.to_string();
    let deleted =
        tokio::task::spawn_blocking(move || crate::native_term::delete_snapshot(&id)).await;
    match deleted {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!(
            session_id = %session_id,
            error = %e,
            "close: failed to delete the terminal snapshot"
        ),
        Err(e) => tracing::warn!(
            session_id = %session_id,
            error = %e,
            "close: snapshot delete task failed"
        ),
    }
}

/// Interactive pane/tab close path. The UI must become usable immediately even
/// if tmux or an attached client is slow to die, so raum's own registries are
/// detached synchronously and the rest runs in the background: once no
/// reattach, Recover or self-heal of the session is in flight (it holds the
/// session's lifecycle lock), whatever that call put back is detached again,
/// the snapshot is deleted and the tmux session is killed. A tab closed while
/// its pane reattaches thus leaves no session behind (`native/PLAN.md`,
/// contract 9 (d)); the quit flush waits for this (`closes_settled`).
fn kill_session_interactive<R: Runtime>(
    app: &AppHandle<R>,
    state: &tauri::State<'_, AppHandleState>,
    session_id: &str,
) -> Result<(), String> {
    state.session_lifecycle.begin_close(session_id);
    if let Err(e) = detach_session(app, state, session_id, true) {
        state.session_lifecycle.end_close(session_id);
        return Err(e);
    }

    let app = app.clone();
    let id = session_id.to_string();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppHandleState>();
        // Takes over the mark set above; ends it however this returns.
        let _closing = Closing {
            lifecycle: &state.session_lifecycle,
            session_id: &id,
        };
        let lock = state.session_lifecycle.lock(&id);
        let _quiet = quiet_session(&lock, &id).await;
        // A reattach that was in flight may have put the session back:
        // a bridge, a ghost, a tracked row, a snapshot.
        if let Err(e) = detach_session(&app, &state, &id, false) {
            tracing::warn!(session_id = %id, error = %e, "terminal_kill: second detach failed");
        }
        delete_snapshot(&id).await;
        let tmux = state.tmux.clone();
        let kill_id = id.clone();
        let kill_res = tokio::task::spawn_blocking(move || tmux.kill_session(&kill_id)).await;
        match kill_res {
            Ok(Ok(())) => {}
            Ok(Err(TmuxError::NonZero { stderr, .. })) if is_session_not_found(&stderr) => {}
            Ok(Err(e)) => {
                tracing::warn!(session_id = %id, error = %e, "terminal_kill: background tmux kill failed");
            }
            Err(e) => {
                tracing::warn!(session_id = %id, error = %e, "terminal_kill: background tmux kill join failed");
            }
        }
    });

    Ok(())
}

/// Shared implementation of [`terminal_kill`] usable from other commands
/// (`worktree_remove`, `project_remove`) that need to fold the per-session
/// kill loop into a single backend call so they can stream progress over a
/// `Channel<ProgressEvent>` instead of round-tripping through the FE. Waits
/// (bounded) for a reattach of the session in flight first, like
/// [`terminal_kill`], then detaches the session before killing it, so its
/// bridge is silenced first and reports no lost connection.
pub(crate) async fn kill_session_inner<R: Runtime>(
    app: &AppHandle<R>,
    state: &tauri::State<'_, AppHandleState>,
    session_id: &str,
) -> Result<(), String> {
    let _closing = Closing::begin(&state.session_lifecycle, session_id);
    let lock = state.session_lifecycle.lock(session_id);
    let _quiet = quiet_session(&lock, session_id).await;
    detach_session(app, state, session_id, true)?;
    delete_snapshot(session_id).await;
    let tmux = state.tmux.clone();
    let id = session_id.to_string();
    let kill_res = tokio::task::spawn_blocking(move || tmux.kill_session(&id))
        .await
        .map_err(|e| format!("spawn_blocking join: {e}"))?;

    // Idempotent: callers (Cmd+R, X-button) can race the pane-death monitor or
    // each other. If tmux already reaped the session, treat it as success — we
    // already cleaned up our side above.
    match kill_res {
        Ok(()) => Ok(()),
        Err(TmuxError::NonZero { stderr, .. }) if is_session_not_found(&stderr) => {
            tracing::debug!(
                session_id = %session_id,
                "terminal_kill: session already gone in tmux, treating as success"
            );
            Ok(())
        }
        Err(e) => Err(format!("tmux kill-session: {e}")),
    }
}

/// Snapshot the live + ghost session ids whose `worktree_id` matches `path`.
/// Returns an empty Vec on lock errors so callers degrade to "delete the
/// worktree anyway"; the FE used to do the same loop best-effort.
pub(crate) fn sessions_for_worktree(
    state: &tauri::State<'_, AppHandleState>,
    worktree_path: &str,
) -> Vec<String> {
    state
        .terminals
        .lock()
        .map(|reg| {
            reg.list()
                .into_iter()
                .filter(|t| t.worktree_id.as_deref() == Some(worktree_path))
                .map(|t| t.session_id)
                .collect()
        })
        .unwrap_or_default()
}

/// Snapshot the session ids tagged with `project_slug`. Sibling of
/// [`sessions_for_worktree`] used by `project_remove`.
pub(crate) fn sessions_for_project(
    state: &tauri::State<'_, AppHandleState>,
    project_slug: &str,
) -> Vec<String> {
    state
        .terminals
        .lock()
        .map(|reg| {
            reg.list()
                .into_iter()
                .filter(|t| t.project_slug.as_deref() == Some(project_slug))
                .map(|t| t.session_id)
                .collect()
        })
        .unwrap_or_default()
}

/// Session ids raum already knows: every id the registry holds (live
/// bridges + rehydrate/adopt ghosts) and every row tracked in
/// `state/sessions.toml`. The reconciler adopts every live tmux session not
/// in this set (`terminal::reconcile`); nothing is ever killed for being
/// outside it.
///
/// `active-layout.toml` is deliberately NOT consulted. It is a frontend-owned
/// geometry cache written on a 500 ms debounce; a crash or Cmd+R within that
/// window leaves a dead tab id behind. The single authority for "which
/// sessions exist" is `state/sessions.toml` (S2), which every spawn/reattach
/// writes and every kill prunes. Shells are tracked in S2 too (see
/// `terminal_spawn`).
///
/// Lock failures are errors (a reconcile with an incomplete set would adopt
/// sessions raum already tracks); unreadable/missing TOML files are tolerated
/// so a fresh install with no state files still reconciles.
pub(crate) fn protected_session_ids(state: &AppHandleState) -> Result<HashSet<String>, String> {
    let mut protected: HashSet<String> = HashSet::new();
    {
        let reg = state
            .terminals
            .lock()
            .map_err(|e| format!("terminals lock: {e}"))?;
        for item in reg.list() {
            protected.insert(item.session_id);
        }
    }
    {
        let store = state
            .config_store
            .lock()
            .map_err(|e| format!("config_store lock: {e}"))?;
        if let Ok(persisted) = store.read_sessions() {
            for row in persisted.sessions {
                protected.insert(row.session_id);
            }
        }
    }
    Ok(protected)
}
