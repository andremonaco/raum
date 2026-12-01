//! `terminal_spawn_background`: start a harness session that nobody is
//! looking at yet.
//!
//! A normal spawn is driven by a mounted, visible pane: the webview measures
//! it, hands over a channel, and the session's first paint lands on screen.
//! Work that raum starts on the user's behalf (a fix Doppel dispatches) must
//! not take over the grid or the focus. Such a session is created here with
//! no pane and no PTY bridge, and registered as a *ghost* — the same record a
//! session recovered after a restart has. It is therefore:
//!
//! * tracked in `sessions.toml` and reporting through the hook socket like
//!   any other session (state, prompts, permission requests);
//! * visible as a chip in the dock, which is how the user brings it forward
//!   (the chip mounts a pane, and the pane reattaches to the live session);
//! * closable from that chip without ever having been opened.
//!
//! That keeps the session-visibility invariant: every live tmux session is
//! user-visible and closable, even one that started in the background.

use std::sync::Arc;

use raum_core::AgentKind;
use raum_core::harness::{
    ModelOverride, harness_launch_command_with_prompt_and_override, parse_opencode_port_arg,
};
use raum_core::review::inject_opencode_brief;
use raum_tmux::TmuxManager;
use tauri::{AppHandle, Manager, Runtime};

use crate::commands::agent::{
    RegisterOptions, cleanup_harness_session, prepare_harness_launch_fast_async,
    register_harness_session_runtime_opts, resolve_project_dir, spawn_harness_launch_refresh,
};
use crate::state::AppHandleState;

use super::entry::emit_terminal_session_upserted;
use super::helpers::{
    generate_session_id, harness_session_env_pairs, now_unix_millis, reserve_localhost_port,
    resolve_spawn_cwd,
};
use super::registry::{GhostEntry, TerminalListItem};

/// Size the pane is created at. The real size is applied when a pane mounts
/// and reattaches.
const BACKGROUND_SIZE: (u32, u32) = (160, 48);

/// Start `kind` in `worktree_id` (or the project root) with `initial_prompt`,
/// in the background. Returns the raum session id.
#[tauri::command]
pub async fn terminal_spawn_background<R: Runtime>(
    app: AppHandle<R>,
    project_slug: String,
    worktree_id: Option<String>,
    kind: AgentKind,
    initial_prompt: Option<String>,
    model_override: Option<ModelOverride>,
) -> Result<String, String> {
    spawn_background(
        app,
        project_slug,
        worktree_id,
        kind,
        initial_prompt,
        model_override,
        None,
    )
    .await
}

/// [`terminal_spawn_background`] for callers inside raum. `added_flags` go
/// after the user's own `extra_flags` for this one session (Doppel narrows
/// a fix session's permissions this way); `None` = the user's flags only.
pub(crate) async fn spawn_background<R: Runtime>(
    app: AppHandle<R>,
    project_slug: String,
    worktree_id: Option<String>,
    kind: AgentKind,
    initial_prompt: Option<String>,
    model_override: Option<ModelOverride>,
    added_flags: Option<String>,
) -> Result<String, String> {
    if kind == AgentKind::Shell {
        return Err("a background session needs a harness".to_string());
    }
    let state: tauri::State<'_, AppHandleState> = app.state();
    let tmux: Arc<TmuxManager> = state.tmux.clone();
    let session_id = generate_session_id(kind);
    let project_dir = resolve_project_dir(&state, Some(&project_slug), worktree_id.as_deref());
    if project_dir.as_os_str().is_empty() {
        return Err("harness spawns require a registered project".to_string());
    }
    let cwd = resolve_spawn_cwd(&state, None, Some(&project_slug), worktree_id.as_deref());

    let report = prepare_harness_launch_fast_async(
        &app,
        kind,
        Some(project_slug.clone()),
        project_dir.clone(),
    )
    .await?;
    if report.binary_missing {
        return Err(format!("binary `{}` not found on PATH", report.binary));
    }
    spawn_harness_launch_refresh(
        app.clone(),
        kind,
        Some(project_slug.clone()),
        project_dir.clone(),
    );

    let extra_flags = state
        .config_store
        .lock()
        .ok()
        .and_then(|store| store.read_config().ok())
        .and_then(|cfg| match kind {
            AgentKind::ClaudeCode => cfg.harnesses.claude_code.extra_flags,
            AgentKind::Codex => cfg.harnesses.codex.extra_flags,
            AgentKind::OpenCode => cfg.harnesses.opencode.extra_flags,
            AgentKind::Shell => None,
        })
        .filter(|s| !s.trim().is_empty());
    let extra_flags = match (extra_flags, added_flags.filter(|s| !s.trim().is_empty())) {
        (Some(own), Some(added)) => Some(format!("{} {}", own.trim(), added.trim())),
        (own, added) => own.or(added),
    };
    let opencode_port: Option<u16> = if kind == AgentKind::OpenCode {
        Some(
            match extra_flags.as_deref().and_then(parse_opencode_port_arg) {
                Some(explicit) => explicit,
                None => reserve_localhost_port()?,
            },
        )
    } else {
        None
    };
    let command = harness_launch_command_with_prompt_and_override(
        kind,
        extra_flags.as_deref(),
        opencode_port,
        initial_prompt.as_deref(),
        model_override.as_ref(),
    )
    .ok_or("no launch command for this harness")?;

    // Same environment a pane-driven spawn gets, so hooks report this
    // session and the `raum` CLI inside it knows its project.
    let event_sock: Option<String> = state
        .event_socket
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|h| h.path.to_string_lossy().into_owned()));
    let project_root = project_dir.to_string_lossy().into_owned();
    let harness_env = harness_session_env_pairs(&state, kind);
    {
        let (tmux, id, cwd) = (tmux.clone(), session_id.clone(), cwd.clone());
        let (slug, worktree) = (project_slug.clone(), worktree_id.clone());
        tokio::task::spawn_blocking(move || {
            let mut env: Vec<(&str, &str)> = vec![
                (raum_hooks::RAUM_SESSION_ENV, id.as_str()),
                (raum_hooks::RAUM_PROJECT_SLUG_ENV, slug.as_str()),
                (raum_hooks::RAUM_PROJECT_ROOT_ENV, project_root.as_str()),
            ];
            if let Some(sock) = event_sock.as_deref() {
                env.push((raum_hooks::RAUM_EVENT_SOCK_ENV, sock));
            }
            if let Some(w) = worktree.as_deref() {
                env.push((raum_hooks::RAUM_WORKTREE_ID_ENV, w));
            }
            for (k, v) in &harness_env {
                env.push((k.as_str(), v.as_str()));
            }
            tmux.new_session_with_env(&id, &cwd, Some("placeholder"), Some(BACKGROUND_SIZE), &env)
        })
        .await
        .map_err(|e| format!("spawn_blocking join: {e}"))?
        .map_err(|e| format!("tmux new-session: {e}"))?;
    }

    let kill = |tmux: Arc<TmuxManager>, id: String| async move {
        let _ = tokio::task::spawn_blocking(move || tmux.kill_session(&id)).await;
    };

    // Tracks the session in `sessions.toml` and wires its hook channels.
    if let Err(err) = register_harness_session_runtime_opts(
        &app,
        &state,
        kind,
        &session_id,
        Some(&project_slug),
        worktree_id.as_deref(),
        project_dir.clone(),
        report.hook_fallback,
        RegisterOptions {
            opencode_port,
            ..RegisterOptions::default()
        },
    ) {
        kill(tmux.clone(), session_id.clone()).await;
        return Err(err);
    }

    let booted = {
        let (tmux, id) = (tmux.clone(), session_id.clone());
        tokio::task::spawn_blocking(move || tmux.respawn_with(&id, &command))
            .await
            .map_err(|e| format!("spawn_blocking join: {e}"))
            .and_then(|r| r.map_err(|e| format!("tmux respawn: {e}")))
    };
    if let Err(err) = booted {
        cleanup_harness_session(&state, &session_id);
        kill(tmux.clone(), session_id.clone()).await;
        return Err(err);
    }

    // Visible and closable from the dock from the first moment.
    let created_unix = now_unix_millis() / 1000;
    let inserted = state.terminals.lock().is_ok_and(|mut reg| {
        reg.upsert_ghost(GhostEntry {
            session_id: session_id.clone(),
            project_slug: Some(project_slug.clone()),
            worktree_id: worktree_id.clone(),
            kind,
            created_unix,
            dead: false,
            recoverable_after_reboot: false,
        })
    });
    if inserted {
        emit_terminal_session_upserted(
            &app,
            &TerminalListItem {
                session_id: session_id.clone(),
                project_slug: Some(project_slug.clone()),
                worktree_id: worktree_id.clone(),
                kind,
                created_unix,
                dead: false,
                recoverable_after_reboot: false,
            },
        );
    }

    // OpenCode takes its first prompt over HTTP once the TUI is up.
    if let (AgentKind::OpenCode, Some(port), Some(brief)) = (
        kind,
        opencode_port,
        initial_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        let brief = brief.to_string();
        tokio::spawn(async move {
            inject_opencode_brief("http://127.0.0.1", port, &cwd, &brief).await;
        });
    }

    tracing::info!(session_id = %session_id, ?kind, "terminal: background session started");
    Ok(session_id)
}
