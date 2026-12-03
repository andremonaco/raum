//! Reattach to an existing tmux session, optionally resuming the harness in
//! it (`resume_after_attach`: self-heal, dead-pane respawn, post-reboot
//! recovery).

use std::sync::Arc;

use raum_core::AgentKind;
use raum_core::config::TMUX_HISTORY_LIMIT;
use raum_tmux::{TmuxError, TmuxManager};
use tauri::{AppHandle, Runtime};

use crate::commands::agent::{
    RegisterOptions, cleanup_harness_session, infer_reattach_hook_fallback,
    register_harness_session_runtime_opts, resolve_project_dir,
};
use crate::state::AppHandleState;

use super::bridge::{
    native_open_size, open_bridge_and_monitor, spawn_pane_context_monitor, spawn_pane_death_monitor,
};
use super::entry::{
    ReattachArgs, ReconnectResult, TerminalEntry, emit_agent_session_removed,
    emit_terminal_session_removed, emit_terminal_session_upserted, shutdown_removed_entry,
};
use super::helpers::{
    clamp_pty_dims, harness_session_env_pairs, now_unix_millis, now_unix_secs, resize_lock_for,
    resolve_harness_extra_flags, resolve_reattach_context, resolve_spawn_cwd,
    sanitize_initial_size, tracked_session_context,
};
use super::registry::{BridgeRuntime, GhostEntry};
use super::respawn::{
    InPlaceError, ResumePreference, ResumeTarget, resolve_resume_target,
    respawn_harness_pane_in_place,
};

/// Kills the lazily-created placeholder tmux session unless explicitly
/// disarmed via [`PlaceholderKillGuard::disarm`]. The post-reboot lazy-create
/// path (`!exists && resume_after_attach`) spins up a real `placeholder`
/// tmux session BEFORE several fallible steps run (history limit, resize
/// lock, harness runtime registration, the bridge open). Any of those can
/// early-exit via `?` or a structured-unavailable return; without this guard
/// the placeholder would linger on the `-L raum` socket as an invisible-but-
/// live session that the user can't see or close — violating invariant 1
/// (session visibility) and leaking one stuck session per failed lazy reboot
/// recovery. The guard kills the placeholder on `Drop` so EVERY early-exit
/// after creation is covered; the success path (and the explicit recoverable
/// teardown, which decides for itself whether to kill) disarms it first.
pub(super) struct PlaceholderKillGuard {
    tmux: Arc<TmuxManager>,
    session_id: String,
    armed: bool,
}

impl PlaceholderKillGuard {
    pub(super) fn new(tmux: Arc<TmuxManager>, session_id: String) -> Self {
        Self {
            tmux,
            session_id,
            armed: true,
        }
    }

    /// Stop the guard from killing the placeholder on drop. Called once the
    /// session has committed (resume succeeded / non-resume bridge landed) or
    /// when an explicit teardown branch takes over responsibility for the
    /// placeholder's fate.
    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PlaceholderKillGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // We're on Drop (often inside an async fn's early return), so we
        // can't await; the kill is a tmux call (bounded, but up to its
        // budget when tmux is slow), so it runs on the blocking pool rather
        // than on the async thread dropping the guard. This only runs on the
        // cold reboot recovery failure path, never on the hot happy path.
        let session_id = self.session_id.clone();
        let tmux = self.tmux.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if let Err(e) = tmux.kill_session(&session_id) {
                tracing::warn!(
                    session_id = %session_id,
                    error = %e,
                    "terminal_reattach: failed to kill leaked placeholder session on early exit"
                );
            } else {
                tracing::info!(
                    session_id = %session_id,
                    "terminal_reattach: killed leaked placeholder session on early exit"
                );
            }
        });
    }
}

/// Re-surface a recoverable harness pane as a `dead: true` recoverable ghost
/// after an in-place resume failed. This is the NON-destructive teardown:
/// unlike [`cleanup_harness_session`] it does NOT call `forget_session` and
/// does NOT emit a session-removed event, so the tracked `sessions.toml` row
/// stays intact (protecting the disk snapshot via the Contract 4 GC keep-set
/// and letting a later Recover resolve the harness id) and the frontend keeps
/// the recoverable ghost instead of dropping the pane to a fresh empty spawn.
///
/// We re-insert an identity-only ghost carrying `dead: true` +
/// `recoverable_after_reboot: true` so `terminal_list` and the
/// `terminal-session-upserted` event reflect the dead-but-recoverable state.
/// Not for a session the user is closing: its tab is gone, and the close
/// removes the session once this reattach is over.
fn resurface_recoverable_ghost<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppHandleState,
    session_id: &str,
    kind: AgentKind,
    project_slug: Option<String>,
    worktree_id: Option<String>,
    created_unix: u64,
) {
    let ghost = GhostEntry {
        session_id: session_id.to_string(),
        project_slug,
        worktree_id,
        kind,
        created_unix,
        dead: true,
        recoverable_after_reboot: true,
    };
    // The check and the upsert are one step against a close beginning.
    state.session_lifecycle.unless_closing(session_id, || {
        let item = {
            let Ok(mut reg) = state.terminals.lock() else {
                tracing::warn!(
                    session_id = %session_id,
                    "terminal_reattach: could not lock registry to re-surface recoverable ghost"
                );
                return;
            };
            reg.upsert_ghost(ghost);
            reg.item(session_id)
        };
        if let Some(item) = item {
            emit_terminal_session_upserted(app, &item);
        }
    });
}

/// What a plain reattach leaves behind when its bridge would not open,
/// from whether tmux still has the session ([`TmuxManager::has_session`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UnbridgedSession {
    /// tmux answered that it is gone (a cold server included): the session
    /// is torn down and its tracked row forgotten.
    Gone,
    /// Still running, or tmux could not say: the tracked row stays, and the
    /// session stays listed and closable.
    Kept,
}

pub(super) fn unbridged_session(still_there: &Result<bool, TmuxError>) -> UnbridgedSession {
    match still_there {
        Ok(false) => UnbridgedSession::Gone,
        Ok(true) | Err(_) => UnbridgedSession::Kept,
    }
}

/// Swap `ghost`'s session from a (bridge-detached) entry to the live ghost
/// row in one registry step, so it is never missing from the list. Returns
/// the entry taken out, for the caller to shut down after the lock.
pub(super) fn swap_entry_for_ghost(
    reg: &mut super::registry::TerminalRegistry,
    ghost: GhostEntry,
) -> Option<TerminalEntry> {
    let entry = reg.remove(&ghost.session_id);
    reg.upsert_ghost(ghost);
    entry
}

/// [`swap_entry_for_ghost`] against the app's registry, unless a close of
/// the session has begun (the close removes it), and tell the frontend.
fn keep_unbridged_session<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppHandleState,
    ghost: GhostEntry,
) {
    let session_id = ghost.session_id.clone();
    state.session_lifecycle.unless_closing(&session_id, || {
        let (removed, item) = {
            let Ok(mut reg) = state.terminals.lock() else {
                tracing::warn!(
                    session_id = %session_id,
                    "terminal_reattach: could not lock registry to keep the unbridged session"
                );
                return;
            };
            let removed = swap_entry_for_ghost(&mut reg, ghost);
            (removed, reg.item(&session_id))
        };
        if let Some(entry) = removed {
            shutdown_removed_entry(entry, true);
        }
        if let Some(item) = item {
            emit_terminal_session_upserted(app, &item);
        }
    });
}

/// Take `session_id`'s entry out of the registry; the caller shuts it down
/// after the lock is released.
fn remove_entry(state: &AppHandleState, session_id: &str) -> Option<TerminalEntry> {
    state
        .terminals
        .lock()
        .ok()
        .and_then(|mut reg| reg.remove(session_id))
}

/// §3.6 — reattach to a pre-existing tmux session that survived a previous
/// raum run. Verifies the session still exists on the `-L raum` socket, then
/// opens a fresh control-mode client the same way `terminal_spawn` does (minus
/// `new-session` and harness boot). The bridge paints the current pane
/// viewport in-band before live output, so no replay is sent from here.
///
/// The frontend invokes this when `TerminalPane` mounts with a persisted
/// `sessionId`. On `Err("not-found")` (or any other error) the caller should
/// fall back to `terminal_spawn` and create a fresh session. A bridge that
/// would not open on a session tmux still has is no such error: the session
/// stays tracked and listed, and the answer is `tmux_timeout` (try again).
///
/// Holds the session's lifecycle lock for its whole run
/// ([`crate::state::SessionLifecycle`]): a second reattach of the session
/// meanwhile (duplicate surfaces, a reload racing the old webview's call)
/// answers `Err("reattach-in-flight")` at once, and a close of the session
/// finishes after it. While a close is under way this call surfaces nothing
/// (no upsert, no ghost: [`crate::state::SessionLifecycle::unless_closing`])
/// and starts no resume; it creates no placeholder once the close has begun
/// (one already being created when it begins is reaped on return). It
/// answers `Err("closed")` when it finds the close at its start, before
/// creating a placeholder or before launching a resume; otherwise it
/// returns its normal answer, unsurfaced.
/// Refused, touching nothing, while the native library is not loaded.
#[tauri::command]
pub async fn terminal_reattach<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppHandleState>,
    mut args: ReattachArgs,
) -> Result<ReconnectResult, String> {
    crate::native_term::ensure_library()?;
    let lifecycle = state.session_lifecycle.lock(&args.session_id);
    let closing = || state.session_lifecycle.is_closing(&args.session_id);
    if closing() {
        return Err("closed".to_string());
    }
    let Ok(_lifecycle_guard) = lifecycle.try_lock() else {
        tracing::debug!(
            session_id = %args.session_id,
            "terminal_reattach: duplicate request ignored while attach is in flight"
        );
        return Err("reattach-in-flight".to_string());
    };
    let tmux: Arc<TmuxManager> = state.tmux.clone();
    let session_id = args.session_id.clone();
    let app_handle = app.clone();

    // Verify the tmux session exists FIRST. If it's gone we want the
    // `"not-found"` fallback to be side-effect free with respect to the
    // user's other panes — removing a stale registry entry or tearing
    // down a still-live bridge before we've even looked at tmux would
    // cause the top-row counters to briefly flash zero.
    let listed = {
        let tmux_for_check = tmux.clone();
        let target = session_id.clone();
        tokio::task::spawn_blocking(move || {
            tmux_for_check
                .list_sessions()
                .map(|sessions| sessions.iter().any(|s| s.id == target))
        })
        .await
        .map_err(|e| format!("spawn_blocking join: {e}"))?
    };
    let exists = match listed {
        Ok(exists) => exists,
        // tmux did not answer: the session may well be alive. Its own answer
        // keeps the pane on it, offering to try again — not "exited", not an
        // error the frontend would read as "gone" and replace with a spawn.
        Err(e) if e.is_timeout() => {
            return Ok(ReconnectResult::tmux_timeout(
                session_id,
                format!("tmux did not answer in time ({e}); the session may still be running"),
            ));
        }
        Err(e) => return Err(format!("tmux list-sessions: {e}")),
    };
    if exists && super::background::background_launch_pending(&session_id) {
        if closing() {
            return Err("closed".to_string());
        }
        if let Err(error) = super::background::retry_background_launch(&tmux, &session_id).await {
            return match error {
                InPlaceError::TmuxTimeout(message) => {
                    Ok(ReconnectResult::tmux_timeout(session_id, message))
                }
                InPlaceError::Failed(message) => Ok(ReconnectResult::unavailable_recoverable(
                    session_id, message,
                )),
            };
        }
        args.resume_after_attach = false;
    } else if !matches!(args.kind, AgentKind::Shell)
        && super::respawn::launch_unconfirmed(&session_id)
    {
        // A provider resume already in progress is reconciled on the usual
        // resume path.
        args.resume_after_attach = true;
    }
    // Resume target resolved exactly ONCE for the whole reattach. Threading
    // this single value through the placeholder env wiring, the harness
    // registration (`opencode_port`), and the eventual `respawn-pane`
    // guarantees raum and the launched harness agree on the OpenCode port —
    // previously the reboot path re-resolved up to three times and each
    // `reserve_localhost_port()` bound a different ephemeral port (Theme 7).
    let mut resolved_resume_target: Option<ResumeTarget> = None;
    // True only when THIS call created the placeholder tmux session below (the
    // post-reboot lazy-create path). Drives the failure teardown so we never
    // leak a live `tail -f /dev/null` placeholder when the harness resume
    // can't commit — and never tear down a session we merely reattached to.
    let mut created_placeholder = false;
    // Armed for the lifetime of a freshly-created placeholder so that ANY
    // fallible early-exit between creation and commit (the `?` operators on
    // `resize_lock_for` / `register_harness_session_runtime_opts`, the
    // bridge-open failure block, the resume-failure teardown) reaps the
    // placeholder instead of leaking it (invariant 1). Disarmed on success
    // and wherever an explicit branch takes over the placeholder's fate.
    let mut placeholder_guard: Option<PlaceholderKillGuard> = None;

    if !exists {
        if !args.resume_after_attach {
            return Err("not-found".to_string());
        }
        if matches!(args.kind, AgentKind::Shell) {
            return Err("not-found".to_string());
        }

        let extra_flags = resolve_harness_extra_flags(&state, args.kind);
        let resume_target = match resolve_resume_target(
            &state,
            &tmux,
            &session_id,
            args.kind,
            extra_flags.as_deref(),
        )
        .await
        {
            Ok(target) => target,
            // The tracked row exists (this is a recover-after-reboot ghost) but
            // we can't resolve a usable resume id/command — surface a STRUCTURED
            // recoverable-unavailable so the frontend keeps the recoverable
            // ghost + replays the disk snapshot instead of spawning fresh.
            Err(err) => return Ok(ReconnectResult::unavailable_recoverable(session_id, err)),
        };
        // Persist the (possibly freshly reserved) OpenCode port so any later
        // read via `tracked_session_opencode_port` short-circuits to the same
        // value. `upsert_tracked_session` is write-once on `opencode_port`, so
        // this never clobbers an existing persisted port.
        if let Some(port) = resume_target.opencode_port
            && let Ok(store) = state.config_store.lock()
            && let Err(e) = store.upsert_tracked_session(
                &session_id,
                args.kind,
                None,
                None,
                Some(port),
                now_unix_millis(),
            )
        {
            tracing::warn!(
                error = %e,
                session_id = %session_id,
                "terminal_reattach: persisting resolved opencode port failed"
            );
        }
        resolved_resume_target = Some(resume_target);

        let (tracked_project_slug, tracked_worktree_id) =
            tracked_session_context(&state, &session_id);
        let (spawn_project_slug, spawn_worktree_id) = resolve_reattach_context(
            (args.project_slug.as_deref(), args.worktree_id.as_deref()),
            (None, None),
            (None, None),
            (
                tracked_project_slug.as_deref(),
                tracked_worktree_id.as_deref(),
            ),
        );
        let cwd = resolve_spawn_cwd(
            &state,
            None,
            spawn_project_slug.as_deref(),
            spawn_worktree_id.as_deref(),
        );
        // The pane may already be drawn natively (showing the stored
        // snapshot while it waits for Recover): start the resumed harness
        // at that terminal's size rather than the caller's guess.
        let initial_size = match native_open_size(&session_id).await {
            Some((c, r)) => Some((u32::from(c), u32::from(r))),
            None => sanitize_initial_size(args.cols, args.rows),
        };
        let raum_session_value = session_id.clone();
        let raum_event_sock_value: Option<String> = state
            .event_socket
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|h| h.path.to_string_lossy().into_owned()));
        let harness_env: Vec<(String, String)> = harness_session_env_pairs(&state, args.kind);
        if closing() {
            return Err("closed".to_string());
        }
        let tmux_for_new = tmux.clone();
        let id_for_new = session_id.clone();
        let created = tokio::task::spawn_blocking(move || {
            let mut env_pairs: Vec<(&str, &str)> =
                vec![(raum_hooks::RAUM_SESSION_ENV, raum_session_value.as_str())];
            if let Some(p) = raum_event_sock_value.as_deref() {
                env_pairs.push((raum_hooks::RAUM_EVENT_SOCK_ENV, p));
            }
            for (k, v) in &harness_env {
                env_pairs.push((k.as_str(), v.as_str()));
            }
            tmux_for_new.new_session_with_env(
                &id_for_new,
                &cwd,
                Some("placeholder"),
                initial_size,
                &env_pairs,
            )
        })
        .await
        .map_err(|e| format!("spawn_blocking join: {e}"))?;
        match created {
            Ok(()) => {}
            // tmux may have created it after all, under this tracked id: the
            // pane offers to try again, and that reattach finds it. Nothing
            // is spawned under a new id.
            Err(e) if e.is_timeout() => {
                return Ok(ReconnectResult::tmux_timeout(
                    session_id,
                    format!("tmux did not answer in time ({e}); try again"),
                ));
            }
            Err(e) => return Err(format!("tmux new-session: {e}")),
        }
        created_placeholder = true;
        placeholder_guard = Some(PlaceholderKillGuard::new(tmux.clone(), session_id.clone()));
    }

    let provider_replay_requested =
        args.resume_after_attach && !matches!(args.kind, AgentKind::Shell);
    if provider_replay_requested && resolved_resume_target.is_none() {
        // The `exists` path (dead-pane respawn / self-heal while the tmux
        // server survived) hasn't resolved a target yet. Resolve it ONCE here
        // and thread it through; a failure becomes a structured recoverable-
        // unavailable instead of a bare Err so the frontend shows Recover.
        let extra_flags = resolve_harness_extra_flags(&state, args.kind);
        match resolve_resume_target(
            &state,
            &tmux,
            &session_id,
            args.kind,
            extra_flags.as_deref(),
        )
        .await
        {
            Ok(target) => resolved_resume_target = Some(target),
            Err(err) => return Ok(ReconnectResult::unavailable_recoverable(session_id, err)),
        }
    }

    {
        let tmux_for_history = tmux.clone();
        let id_for_history = session_id.clone();
        tokio::task::spawn_blocking(move || {
            tmux_for_history.set_history_limit(&id_for_history, TMUX_HISTORY_LIMIT);
        })
        .await
        .map_err(|e| format!("spawn_blocking join: {e}"))?;
    }

    // Shut down the stale bridge on the existing registry entry WITHOUT
    // removing it. The entry stays visible to `terminal_list` for the
    // duration of the reattach, so the top-row counters don't flash to
    // zero during webview reload. Webview-reload path: Rust survives and
    // the old bridge still runs; it is torn down before the new one is
    // wired, so one client feeds the session's terminal. Full-restart path: no
    // prior entry exists, `had_entry == false` tells us to insert
    // fresh below.
    //
    // `promoted_ghost` catches the separate case where the startup
    // rehydrate task registered an identity-only row; we remove it from
    // the ghost map so the subsequent `reg.insert(TerminalEntry { … })`
    // lands a real bridged entry instead of duplicating the session id.
    let (existing_item, had_entry, promoted_ghost) = {
        let mut reg = state
            .terminals
            .lock()
            .map_err(|e| format!("terminals lock: {e}"))?;
        let existing = reg.item(&session_id);
        let detached = reg.detach_bridge(&session_id);
        let ghost = reg.promote_ghost(&session_id);
        (existing, detached, ghost)
    };
    // Shut the stale client down outside the registry lock.
    let had_entry = had_entry.is_some_and(|stale| {
        stale.shutdown_silent();
        true
    });
    if had_entry {
        tracing::info!(session_id = %session_id, "terminal_reattach: tearing down stale bridge");
    }
    if promoted_ghost.is_some() {
        tracing::info!(session_id = %session_id, "terminal_reattach: promoted rehydrate ghost");
    }

    let (tracked_project_slug, tracked_worktree_id) = tracked_session_context(&state, &session_id);
    let (effective_project_slug, effective_worktree_id) = resolve_reattach_context(
        (args.project_slug.as_deref(), args.worktree_id.as_deref()),
        (
            existing_item
                .as_ref()
                .and_then(|item| item.project_slug.as_deref()),
            existing_item
                .as_ref()
                .and_then(|item| item.worktree_id.as_deref()),
        ),
        (
            promoted_ghost
                .as_ref()
                .and_then(|ghost| ghost.project_slug.as_deref()),
            promoted_ghost
                .as_ref()
                .and_then(|ghost| ghost.worktree_id.as_deref()),
        ),
        (
            tracked_project_slug.as_deref(),
            tracked_worktree_id.as_deref(),
        ),
    );
    // Preserve the session's original creation timestamp for any recoverable
    // re-surface below (resume / bridge-open failure). Prefer the existing
    // registry entry, then the rehydrate ghost, falling back to "now".
    let recover_created_unix = existing_item
        .as_ref()
        .map(|item| item.created_unix)
        .or_else(|| promoted_ghost.as_ref().map(|ghost| ghost.created_unix))
        .unwrap_or_else(now_unix_secs);
    // Shell sessions are tracked in `state/sessions.toml` like harnesses so
    // the orphan/stale reapers never mistake them for leaks (see
    // `terminal_spawn`). Re-upserting here migrates shells spawned before
    // tracking existed and self-heals a row lost to a partial cleanup —
    // `upsert_tracked_session` is write-once on metadata, so repeat calls
    // are harmless.
    if matches!(args.kind, AgentKind::Shell) {
        let created_at_unix_ms = existing_item
            .as_ref()
            .map(|item| item.created_unix)
            .or_else(|| promoted_ghost.as_ref().map(|ghost| ghost.created_unix))
            .map_or_else(now_unix_millis, |secs| secs * 1000);
        if let Ok(store) = state.config_store.lock()
            && let Err(e) = store.upsert_tracked_session(
                &session_id,
                AgentKind::Shell,
                effective_project_slug.as_deref(),
                effective_worktree_id.as_deref(),
                None,
                created_at_unix_ms,
            )
        {
            tracing::warn!(
                error = %e,
                session_id = %session_id,
                "terminal_reattach: tracking shell session failed"
            );
        }
    }

    // A session the native grid draws is reattached at its native
    // terminal's size — the pre-attach resize, the alt-screen bounce and the
    // bridge all use it — so tmux is never resized to the caller's guess and
    // back (the seed's resize remains the safety net). Otherwise the size the
    // caller passed. Neither (a pane that was never laid out, not drawn):
    // tmux keeps the size it has — no resize, no bounce — so a harness is not
    // repainted at a guess in the background; the terminal's first size
    // report sizes it once the pane is shown.
    let size = match native_open_size(&session_id).await {
        Some(size) => Some(size),
        None => args.cols.zip(args.rows).map(|(c, r)| clamp_pty_dims(c, r)),
    };
    let project_dir = resolve_project_dir(
        &state,
        effective_project_slug.as_deref(),
        effective_worktree_id.as_deref(),
    );
    let resume_after_attach = provider_replay_requested;
    let resize_lock = resize_lock_for(&state, &session_id)?;
    let _resize_guard = resize_lock.lock().await;

    if !matches!(args.kind, AgentKind::Shell) {
        crate::commands::agent::ensure_bridge_running(&app, &state.agent_events);
        let hook_fallback = infer_reattach_hook_fallback(
            &state,
            args.kind,
            effective_project_slug.as_deref(),
            project_dir.clone(),
        );
        // Skip both channel re-registration and the seed emit so any
        // state-machine + channel subscriptions the startup rehydrate
        // task set up are preserved. The frontend's
        // `hydrateHarnessStateAfterReattach` pulls the current state
        // via `agent_state(session_id)` right after this resolves, so a
        // suppressed seed emit is harmless.
        register_harness_session_runtime_opts(
            &app,
            &state,
            args.kind,
            &session_id,
            effective_project_slug.as_deref(),
            effective_worktree_id.as_deref(),
            project_dir.clone(),
            hook_fallback,
            RegisterOptions {
                skip_channels_if_present: true,
                skip_seed_emit: true,
                // Thread the SAME OpenCode port the resume command will launch
                // on so raum's out-of-band SSE/state channel targets the live
                // server instead of the discover-port default (Theme 7).
                opencode_port: resolved_resume_target
                    .as_ref()
                    .and_then(|t| t.opencode_port),
                skip_tracked_upsert: false,
            },
        )?;
    }

    let (pane_context_dirty_tx, context_task) = if matches!(args.kind, AgentKind::Shell) {
        (None, None)
    } else {
        let (dirty_tx, task) =
            spawn_pane_context_monitor(app.clone(), state.tmux.clone(), session_id.clone());
        (Some(dirty_tx), Some(task))
    };

    // Reattach is per-pane-mode. We branch on the pane's *runtime* alt-screen
    // state so it adapts to either rendering mode for Codex and Claude Code.
    //
    // * Alt-screen TUIs (OpenCode by default, Codex or Claude Code in fullscreen):
    //   the harness owns the entire viewport and repaints from source on
    //   every SIGWINCH, so we force a clean repaint via a +1/-1 column
    //   resize bounce. The tmux attach repaint plus the harness's own
    //   SIGWINCH handler produce a current frame at the live width.
    //
    // * Inline / soft-wrap panes (Claude Code legacy inline, shell):
    //   a single resize to the live size before the bridge opens. The
    //   native terminal is re-seeded from tmux once the bridge delivers
    //   (`native_term::slot`), so nothing is replayed from here.
    //   Cross-reboot restore is the disk-backed snapshot.
    //
    // Provider replay (`resume_after_attach`) intentionally skips both
    // paths: the fresh bridge must be consuming bytes before
    // `respawn-pane` starts the harness resume command, otherwise a large
    // transcript repaint can be rendered only into tmux while the terminal
    // misses part of the stream.
    let pane_alt_screen = if resume_after_attach || size.is_none() {
        // Provider replay forces a brand-new resume command into the pane;
        // the alt-screen state we'd read here is about to be replaced.
        false
    } else {
        let tmux_for_alt = tmux.clone();
        let id_for_alt = session_id.clone();
        tokio::task::spawn_blocking(move || tmux_for_alt.is_alternate_on(&id_for_alt))
            .await
            .map_err(|e| format!("spawn_blocking join: {e}"))?
            .unwrap_or(false)
    };

    if let Some((cols, rows)) = size {
        if pane_alt_screen {
            // SIGWINCH bounce: resize to one less column and back. tmux's own
            // attach repaint handles the visible frame; the bounce guarantees
            // the inner harness fires its SIGWINCH handler even when the
            // post-resize geometry equals the pre-resize geometry (raum
            // restart at identical window size).
            let bounce_cols = cols.saturating_sub(1).max(1);
            let tmux_for_bounce = tmux.clone();
            let id_for_bounce = session_id.clone();
            let _ = tokio::task::spawn_blocking(move || {
                tmux_for_bounce.resize(&id_for_bounce, u32::from(bounce_cols), u32::from(rows))
            })
            .await;
            let tmux_for_resize = tmux.clone();
            let id_for_resize = session_id.clone();
            match tokio::task::spawn_blocking(move || {
                tmux_for_resize.resize(&id_for_resize, u32::from(cols), u32::from(rows))
            })
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!(
                    session_id = %session_id,
                    error = %e,
                    "terminal_reattach: alt-screen resize bounce failed"
                ),
                Err(e) => tracing::warn!(
                    session_id = %session_id,
                    error = %e,
                    "terminal_reattach: alt-screen resize bounce task failed"
                ),
            }
        } else {
            // Inline / shell: single resize before the bridge opens. Otherwise
            // a restart into a larger window first paints the old, smaller
            // tmux surface and only fixes itself once the live client catches
            // up.
            let tmux_for_resize = tmux.clone();
            let id_for_resize = session_id.clone();
            match tokio::task::spawn_blocking(move || {
                tmux_for_resize.resize(&id_for_resize, u32::from(cols), u32::from(rows))
            })
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => tracing::warn!(
                    session_id = %session_id,
                    error = %e,
                    "terminal_reattach: pre-snapshot resize failed"
                ),
                Err(e) => tracing::warn!(
                    session_id = %session_id,
                    error = %e,
                    "terminal_reattach: pre-snapshot resize task failed"
                ),
            }
        }
    }

    // Open the fresh bridge + monitor. This is the only long-running
    // work, and we hold no registry lock across it.
    let (bridge, bridge_output_cancelled) = match open_bridge_and_monitor(
        app,
        tmux.clone(),
        session_id.clone(),
        args.kind,
        size,
        state.session_activity.clone(),
        state.channel_event_tx.lock().ok().and_then(|g| g.clone()),
        pane_context_dirty_tx,
    )
    .await
    {
        Ok(handles) => handles,
        Err(err) => {
            if let Some(task) = context_task.as_ref() {
                task.abort();
            }
            if resume_after_attach {
                // Recoverable harness path (post-reboot lazy recreate or
                // Cmd+R self-heal of a tracked harness). The bridge could not
                // open, but the conversation is still recoverable: do NOT
                // forget the tracked row and do NOT emit session-removed.
                // Tear down only the in-registry bridge entry, re-surface a
                // dead:true recoverable ghost so the frontend keeps the pane,
                // and let `placeholder_guard` reap a freshly-created
                // placeholder on return (it kills only when WE created it,
                // never a pre-existing session). Returning the structured
                // recoverable-unavailable keeps Contract 4's GC keep-set
                // protecting the snapshot for a later Recover.
                if let Some(entry) = remove_entry(&state, &session_id) {
                    shutdown_removed_entry(entry, true);
                }
                resurface_recoverable_ghost(
                    &app_handle,
                    &state,
                    &session_id,
                    args.kind,
                    effective_project_slug.clone(),
                    effective_worktree_id.clone(),
                    recover_created_unix,
                );
                tracing::warn!(
                    session_id = %session_id,
                    kind = ?args.kind,
                    error = %err,
                    created_placeholder,
                    "terminal_reattach: bridge open failed on recoverable path; kept recoverable ghost"
                );
                return Ok(ReconnectResult::unavailable_recoverable(session_id, err));
            }
            // Non-resume reattach (webview reload / remount). There is never
            // a placeholder on this path (it is only created on the resume
            // branch above), so nothing to disarm. A bridge that would not
            // open says nothing about the session itself: ask tmux.
            let still_there = {
                let tmux_for_check = tmux.clone();
                let id_for_check = session_id.clone();
                tokio::task::spawn_blocking(move || tmux_for_check.has_session(&id_for_check))
                    .await
                    .map_err(|e| format!("spawn_blocking join: {e}"))?
            };
            if unbridged_session(&still_there) == UnbridgedSession::Gone {
                // Gone: the legacy teardown of a session we were merely
                // re-bridging.
                cleanup_harness_session(&state, &session_id);
                if had_entry && let Some(entry) = remove_entry(&state, &session_id) {
                    shutdown_removed_entry(entry, true);
                }
                emit_terminal_session_removed(&app_handle, &session_id);
                emit_agent_session_removed(&app_handle, &session_id);
                return Err(err);
            }
            // Still running (or tmux could not say): forgetting its tracked
            // row (harness session id, last prompt) and reporting it removed
            // would orphan a live session. Keep the row, keep the session
            // listed and closable as an unbridged live ghost, and let the
            // pane offer to try again instead of spawning in its place.
            keep_unbridged_session(
                &app_handle,
                &state,
                GhostEntry {
                    session_id: session_id.clone(),
                    project_slug: effective_project_slug.clone(),
                    worktree_id: effective_worktree_id.clone(),
                    kind: args.kind,
                    created_unix: recover_created_unix,
                    dead: false,
                    recoverable_after_reboot: false,
                },
            );
            tracing::warn!(
                session_id = %session_id,
                kind = ?args.kind,
                error = %err,
                "terminal_reattach: bridge open failed; the session is kept"
            );
            return Ok(ReconnectResult::tmux_timeout(
                session_id,
                format!("could not open the terminal stream ({err}); the session is kept"),
            ));
        }
    };
    let monitor_task = if resume_after_attach {
        None
    } else {
        Some(spawn_pane_death_monitor(
            app_handle.clone(),
            tmux.clone(),
            session_id.clone(),
        ))
    };

    // Land the fresh handles: replace on the existing entry (webview reload)
    // or insert a brand-new one (full app restart — the
    // backend started empty so `detach_bridge` returned nothing).
    let mut vanished = None;
    let item = {
        let mut reg = state
            .terminals
            .lock()
            .map_err(|e| format!("terminals lock: {e}"))?;
        if had_entry {
            let runtime = BridgeRuntime {
                bridge,
                bridge_output_cancelled,
                monitor_task,
                context_task,
            };
            if let Err(orphaned) = reg.replace_bridge(&session_id, runtime) {
                // The entry was removed concurrently (a `terminal_kill`
                // raced the reattach). The bridge we just built is shut
                // down once the registry lock is released, below.
                tracing::warn!(
                    session_id = %session_id,
                    "terminal_reattach: entry vanished between detach and replace"
                );
                vanished = Some(orphaned);
            }
        } else {
            // Prefer the rehydrated ghost's `created_unix` so the
            // session timestamp survives a restart. Args (from the
            // frontend) supersede the ghost for project/worktree —
            // the frontend knows the active project context — but
            // fall back to the ghost when args are None (happens
            // when the reattach came from a TerminalPane that didn't
            // receive project context, e.g. an orphaned cell).
            let (created_unix, ghost_project, ghost_worktree) = match promoted_ghost {
                Some(g) => (g.created_unix, g.project_slug, g.worktree_id),
                None => (now_unix_secs(), None, None),
            };
            reg.insert(TerminalEntry {
                session_id: session_id.clone(),
                project_slug: effective_project_slug.clone().or(ghost_project),
                worktree_id: effective_worktree_id.clone().or(ghost_worktree),
                kind: args.kind,
                created_unix,
                bridge,
                bridge_output_cancelled,
                monitor_task,
                context_task,
            });
        }
        reg.item(&session_id)
    };
    if let Some(orphaned) = vanished {
        orphaned.shutdown_silent();
    }
    // On the resume path the entry is in the registry (so resize/input work
    // while the harness boots) but we intentionally DEFER the upserted emit
    // until `respawn-pane` has committed. Emitting now would tell the frontend
    // the pane is a healthy live bridge while it is still showing the silent
    // placeholder; if the resume then fails we'd have to walk that back. On
    // the non-resume path emit immediately as before. A session being closed
    // is not surfaced again at all (the check and the emit are one step
    // against a close beginning).
    if !resume_after_attach && let Some(item) = item.as_ref() {
        state.session_lifecycle.unless_closing(&session_id, || {
            emit_terminal_session_upserted(&app_handle, item);
        });
    }

    if resume_after_attach && closing() {
        // Its tab is gone: launching the resume would only start a harness
        // the close kills right after this returns. Take the entry inserted
        // above out and silence its bridge now, so killing the placeholder
        // we created (`placeholder_guard`, on return) reports no lost
        // bridge; the close removes whatever else is left.
        if let Some(entry) = remove_entry(&state, &session_id) {
            shutdown_removed_entry(entry, true);
        }
        return Err("closed".to_string());
    }

    if resume_after_attach {
        // On the resume path `resolved_resume_target` is always Some (resolved
        // once above). Thread it through pre-resolved so respawn does not bind
        // a divergent OpenCode port (Theme 7); fall back to ResolveResume only
        // for the defensive None case.
        let resume_pref = match resolved_resume_target.take() {
            Some(target) => ResumePreference::PreResolved(target),
            None => ResumePreference::ResolveResume,
        };
        let respawn_result =
            respawn_harness_pane_in_place(&tmux, &state, &session_id, args.kind, resume_pref).await;
        match respawn_result {
            Ok(cmd) => {
                // Resume committed — the session is real and live. Disarm the
                // placeholder reaper so we keep the now-committed session.
                if let Some(mut guard) = placeholder_guard.take() {
                    guard.disarm();
                }
                let monitor =
                    spawn_pane_death_monitor(app_handle.clone(), tmux.clone(), session_id.clone());
                match state.terminals.lock() {
                    Ok(mut reg) => {
                        let _ = reg.set_monitor_task(&session_id, monitor);
                    }
                    Err(e) => {
                        monitor.abort();
                        tracing::warn!(
                            session_id = %session_id,
                            error = %e,
                            "terminal_reattach: failed to install post-resume pane monitor"
                        );
                    }
                }
                // Resume committed — NOW surface the live pane to the
                // frontend (unless it is being closed meanwhile).
                if let Some(item) = item {
                    state.session_lifecycle.unless_closing(&session_id, || {
                        emit_terminal_session_upserted(&app_handle, &item);
                    });
                }
                tracing::info!(
                    session_id = %session_id,
                    kind = ?args.kind,
                    cmd = %cmd,
                    "terminal_reattach: resumed harness after bridge attach",
                );
            }
            Err(InPlaceError::TmuxTimeout(message)) => {
                // tmux did not answer the launch: the harness may be running,
                // or the placeholder still waiting. Nothing is known, so
                // nothing is torn down: the placeholder (ours or not) stays,
                // the bridge stays, the tracked row stays. The pane-death
                // monitor watches it; Retry reattaches, and the launch is
                // finished then without a second harness (`landed_launch`).
                if let Some(mut guard) = placeholder_guard.take() {
                    guard.disarm();
                }
                let monitor =
                    spawn_pane_death_monitor(app_handle.clone(), tmux.clone(), session_id.clone());
                match state.terminals.lock() {
                    Ok(mut reg) => {
                        let _ = reg.set_monitor_task(&session_id, monitor);
                    }
                    Err(_) => monitor.abort(),
                }
                if let Some(item) = item {
                    state.session_lifecycle.unless_closing(&session_id, || {
                        emit_terminal_session_upserted(&app_handle, &item);
                    });
                }
                tracing::warn!(
                    session_id = %session_id,
                    kind = ?args.kind,
                    error = %message,
                    created_placeholder,
                    "terminal_reattach: tmux did not answer the harness launch; kept the session"
                );
                return Ok(ReconnectResult::tmux_timeout(session_id, message));
            }
            Err(InPlaceError::Failed(err)) => {
                // RECOVERABLE teardown. The harness resume could not commit
                // (stale/pruned id, version prompt, MCP failure during the
                // grace window) — but the conversation is still recoverable.
                //
                // We MUST keep the recoverable state the structured result
                // promises:
                //   * do NOT call `cleanup_harness_session` — its
                //     `forget_session` permanently deletes the tracked
                //     `sessions.toml` row that carries `harness_session_id` /
                //     `last_prompt_text` / `opencode_port`. That row is what
                //     Contract 4's GC keep-set uses to protect the disk
                //     snapshot, and what a later Recover needs to resolve a
                //     resume id. Forgetting it makes `recoverable: true` a lie
                //     and dooms the snapshot on the next boot.
                //   * do NOT emit `terminal-session-removed` /
                //     `agent-session-removed` — that would drop the pane from
                //     the grid. Instead re-surface a `dead: true` recoverable
                //     ghost (an UPSERT, not a removal) so the frontend keeps
                //     the pane and shows the Recover overlay.
                //
                // We still tear down the in-registry bridge entry (the bridge
                // is dead) and handle the placeholder: kill it ONLY when WE
                // created it on the lazy reboot path (`created_placeholder`);
                // a pre-existing (`exists == true`) session — e.g. a Cmd+R
                // self-heal of a live tracked pane — is NEVER killed here, it
                // is re-surfaced as a recoverable ghost (invariant 1).
                if let Some(entry) = remove_entry(&state, &session_id) {
                    shutdown_removed_entry(entry, true);
                }
                // `placeholder_guard` would kill the placeholder on drop; take
                // it so we control the timing explicitly (await the kill) and
                // never reap a pre-existing session.
                let guard = placeholder_guard.take();
                if let Some(mut guard) = guard {
                    // We created the placeholder — disarm the drop-reaper and
                    // kill it ourselves (awaited) so the lazy-create leaves no
                    // invisible-but-live session behind.
                    guard.disarm();
                    let tmux_for_kill = tmux.clone();
                    let id_for_kill = session_id.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        tmux_for_kill.kill_session(&id_for_kill)
                    })
                    .await;
                }
                resurface_recoverable_ghost(
                    &app_handle,
                    &state,
                    &session_id,
                    args.kind,
                    effective_project_slug.clone(),
                    effective_worktree_id.clone(),
                    recover_created_unix,
                );
                tracing::warn!(
                    session_id = %session_id,
                    kind = ?args.kind,
                    error = %err,
                    created_placeholder,
                    "terminal_reattach: harness resume failed; kept tracked row + recoverable ghost"
                );
                return Ok(ReconnectResult::unavailable_recoverable(session_id, err));
            }
        }
    }

    // Committed via the non-resume / successful-resume happy path. Any
    // placeholder is now a real session — disarm the reaper so we keep it.
    if let Some(mut guard) = placeholder_guard.take() {
        guard.disarm();
    }

    tracing::info!(
        session_id = %session_id,
        ?size,
        had_entry,
        "terminal_reattach: bridge ready"
    );

    if resume_after_attach {
        Ok(ReconnectResult::provider_replay(session_id))
    } else {
        Ok(ReconnectResult::live_bridge(session_id))
    }
}
