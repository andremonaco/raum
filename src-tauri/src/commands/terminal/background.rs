//! [`spawn_background`]: start a harness session that nobody is looking at
//! yet.
//!
//! A normal spawn is driven by a mounted, visible pane: the grid measures
//! it, and its native surface draws the session.
//! Work that raum starts on the user's behalf (a fix doppel dispatches) must
//! not take over the grid or the focus. Such a session is created here with
//! no pane or native surface, and registered as a *ghost* — the same record a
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

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use raum_core::AgentKind;
use raum_core::harness::launch::shell_single_quote;
use raum_core::harness::{
    ModelOverride, harness_launch_command_with_prompt_and_override, parse_opencode_port_arg,
};
use raum_core::provenance::PromptAuthor;
use raum_core::review::inject_opencode_brief;
use raum_tmux::TmuxManager;
use tauri::{AppHandle, Manager, Runtime};

use crate::commands::agent::{
    RegisterOptions, cleanup_harness_session, prepare_harness_launch_fast_async,
    register_harness_session_runtime_opts, resolve_project_dir, spawn_harness_launch_refresh,
};
use crate::state::AppHandleState;

use super::entry::{emit_agent_session_removed, emit_terminal_session_upserted};
use super::helpers::{
    generate_session_id, harness_session_env_pairs, now_unix_millis, reserve_localhost_port,
    resolve_spawn_cwd,
};
use super::registry::GhostEntry;
use super::respawn::{InPlaceError, landed_background_launch, launch_in_place};
use super::spawn::{TMUX_TIMEOUT, reconcile_soon};

/// Size the pane is created at. The real size is applied when a pane mounts
/// and reattaches.
const BACKGROUND_SIZE: (u32, u32) = (160, 48);

#[derive(Clone)]
struct PendingLaunch {
    command: String,
    cwd: PathBuf,
    /// OpenCode takes its first prompt over HTTP, after the TUI starts.
    brief: Option<(u16, String)>,
}

static PENDING_LAUNCHES: LazyLock<Mutex<HashMap<String, PendingLaunch>>> =
    LazyLock::new(Mutex::default);

pub(super) fn background_launch_pending(session_id: &str) -> bool {
    PENDING_LAUNCHES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .contains_key(session_id)
}

pub(crate) fn forget_background_launch(session_id: &str) {
    PENDING_LAUNCHES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(session_id);
}

impl PendingLaunch {
    fn deliver_brief(self) {
        if let Some((port, brief)) = self.brief {
            tokio::spawn(async move {
                inject_opencode_brief("http://127.0.0.1", port, &self.cwd, &brief).await;
            });
        }
    }
}

#[derive(Debug)]
pub(crate) struct BackgroundLaunch {
    pub session_id: String,
    /// There is a tracked session, but tmux still hasn't confirmed its launch.
    pub unconfirmed: Option<String>,
}

/// The flags and environment a background session starts with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum SessionFlags {
    /// The user's own `extra_flags` for the harness.
    #[default]
    Own,
    /// Only these, never the user's own, with the environment changed as
    /// [`env_prefix`] says: an isolated fix session doppel starts
    /// ([`raum_core::doppel::HeadlessHarness::worker_flags`]).
    Only {
        flags: String,
        unset_env: &'static [&'static str],
        set_env: &'static [(&'static str, &'static str)],
    },
}

/// `env -u NAME … NAME=value … ` to put before a launch command, so the
/// harness and everything it runs start without `unset` and with `set`.
/// Empty when there is nothing to change.
pub(crate) fn env_prefix(unset: &[&str], set: &[(&str, &str)]) -> String {
    if unset.is_empty() && set.is_empty() {
        return String::new();
    }
    let mut prefix = "env".to_string();
    for name in unset {
        prefix.push_str(" -u ");
        prefix.push_str(&shell_single_quote(name));
    }
    for (name, value) in set {
        prefix.push(' ');
        prefix.push_str(&shell_single_quote(&format!("{name}={value}")));
    }
    prefix.push(' ');
    prefix
}

/// Start `kind` in `worktree_id` (or the project root) with `initial_prompt`,
/// in the background, with `flags` ([`SessionFlags`]). `prompt_author` is who
/// wrote `initial_prompt`; it is recorded before the harness starts.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn spawn_background<R: Runtime>(
    app: AppHandle<R>,
    project_slug: String,
    worktree_id: Option<String>,
    kind: AgentKind,
    initial_prompt: Option<String>,
    prompt_author: PromptAuthor,
    model_override: Option<ModelOverride>,
    flags: SessionFlags,
) -> Result<BackgroundLaunch, String> {
    crate::native_term::ensure_library()?;
    if kind == AgentKind::Shell {
        return Err("a background session needs a harness".to_string());
    }
    let state: tauri::State<'_, AppHandleState> = app.state();
    let tmux: Arc<TmuxManager> = state.tmux.clone();
    let session_id = generate_session_id(kind);
    if let Some(prompt) = initial_prompt.as_deref().filter(|p| !p.trim().is_empty()) {
        crate::prompt_delivery::record_delivery(
            &state.deliveries,
            &session_id,
            prompt_author,
            prompt,
        );
    }
    let lifecycle = state.session_lifecycle.lock(&session_id);
    let _launch_guard = lifecycle.lock().await;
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

    let (extra_flags, prefix) = match flags {
        SessionFlags::Own => (
            state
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
                .filter(|s| !s.trim().is_empty()),
            String::new(),
        ),
        SessionFlags::Only {
            flags,
            unset_env,
            set_env,
        } => (
            Some(flags).filter(|s| !s.trim().is_empty()),
            env_prefix(unset_env, set_env),
        ),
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
    let command = crate::commands::usage::claude_overlay(
        &state,
        kind,
        harness_launch_command_with_prompt_and_override(
            kind,
            extra_flags.as_deref(),
            opencode_port,
            initial_prompt.as_deref(),
            model_override.as_ref(),
        ),
    )
    .map(|command| format!("{prefix}{command}"))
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
        .map_err(|e| {
            if e.is_timeout() {
                reconcile_soon(&app);
                format!("{TMUX_TIMEOUT}: tmux new-session: {e}")
            } else {
                format!("tmux new-session: {e}")
            }
        })?;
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

    let request = PendingLaunch {
        command,
        cwd,
        brief: opencode_port.zip(
            initial_prompt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        ),
    };
    let launched = launch_background(&tmux, &session_id, &request.command).await;
    let unconfirmed = match launched {
        Ok(unconfirmed) => unconfirmed,
        Err(err) => {
            cleanup_harness_session(&state, &session_id);
            kill(tmux.clone(), session_id.clone()).await;
            emit_agent_session_removed(&app, &session_id);
            return Err(err);
        }
    };

    if unconfirmed.is_some() {
        PENDING_LAUNCHES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session_id.clone(), request);
    } else {
        request.deliver_brief();
    }

    // Visible and closable from the dock from the first moment.
    let ghost = GhostEntry {
        session_id: session_id.clone(),
        project_slug: Some(project_slug),
        worktree_id,
        kind,
        created_unix: now_unix_millis() / 1000,
        dead: false,
        recoverable_after_reboot: false,
    };
    let item = ghost.list_item();
    let inserted = state
        .terminals
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .upsert_ghost(ghost);
    if inserted {
        emit_terminal_session_upserted(&app, &item);
    }

    if let Some(reason) = &unconfirmed {
        tracing::warn!(%session_id, ?kind, %reason, "terminal: background launch unconfirmed");
    } else {
        tracing::info!(%session_id, ?kind, "terminal: background session started");
    }
    Ok(BackgroundLaunch {
        session_id,
        unconfirmed,
    })
}

/// After a timeout, check whether the placeholder was actually replaced by
/// a live harness. While the answer is uncertain, keep the tracked session.
pub(super) async fn launch_background(
    tmux: &Arc<TmuxManager>,
    session_id: &str,
    command: &str,
) -> Result<Option<String>, String> {
    match launch_in_place(tmux, session_id, command, None).await {
        Ok(()) => Ok(None),
        Err(InPlaceError::Failed(error)) => Err(error),
        Err(InPlaceError::TmuxTimeout(launch_error)) => {
            match landed_background_launch(tmux, session_id).await {
                Ok(Some(_)) => Ok(None),
                Ok(None) => Err(format!("{launch_error}; the harness is not running")),
                Err(error) => Ok(Some(format!(
                    "{TMUX_TIMEOUT}: {error}; the session is kept in the dock"
                ))),
            }
        }
    }
}

/// Opening a pending background session reconciles the original launch
/// under the session lifecycle lock. Only the placeholder can be replaced.
pub(super) async fn retry_background_launch(
    tmux: &Arc<TmuxManager>,
    session_id: &str,
) -> Result<(), InPlaceError> {
    let request = PENDING_LAUNCHES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(session_id)
        .cloned();
    let Some(request) = request else {
        return Ok(());
    };
    complete_background_launch(tmux, session_id, &request.command).await?;
    forget_background_launch(session_id);
    request.deliver_brief();
    Ok(())
}

pub(super) async fn complete_background_launch(
    tmux: &Arc<TmuxManager>,
    session_id: &str,
    command: &str,
) -> Result<(), InPlaceError> {
    if landed_background_launch(tmux, session_id).await?.is_none() {
        launch_in_place(tmux, session_id, command, None).await?;
    }
    Ok(())
}
