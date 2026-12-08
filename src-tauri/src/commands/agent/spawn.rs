//! The full harness launch preflight (`prepare_harness_launch`) and the
//! background refresh that runs it after every spawn.

use std::path::PathBuf;

use raum_core::agent::AgentKind;
use raum_core::harness::setup::{SetupContext, SetupExecutor, which_cached};
use raum_core::paths;
use raum_hydration::worktree_list as git_worktree_list;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tracing::{info, warn};

use super::runtime::ensure_bridge_running;
use crate::state::AppHandleState;

/// Write the harness's setup plan (hook scripts, managed config, trust
/// entries) and run its selftest, reporting both to the frontend. The
/// spawn itself already ran the fast preflight
/// ([`super::runtime::prepare_harness_launch_fast`]); this is the slow half.
async fn prepare_harness_launch<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppHandleState,
    harness: AgentKind,
    project_slug: Option<&str>,
    project_dir: PathBuf,
) -> Result<(), String> {
    ensure_bridge_running(app, &state.agent_events);

    let adapter = {
        let registry = state
            .agents
            .lock()
            .map_err(|e| format!("agent registry lock: {e}"))?;
        registry
            .find_adapter(harness)
            .ok_or_else(|| format!("no adapter registered for {:?}", harness))?
    };

    let binary = adapter.binary_path().to_string();
    let binary_on_path = tokio::task::spawn_blocking(move || which_cached(&binary))
        .await
        .unwrap_or(false);
    if !binary_on_path {
        info!(
            binary = adapter.binary_path(),
            harness = ?harness,
            "prepare_harness_launch: binary missing on PATH"
        );
        return Ok(());
    }

    let hooks_dir = paths::hooks_dir();
    let event_sock = paths::event_socket_path();
    let home_dir = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
    // Pre-declare every worktree + the project root as Codex-trusted so
    // the spawn-time managed-TOML regenerate does not wipe Codex's
    // per-path trust acceptance on each launch. `git worktree list`
    // errors (e.g. not a git repo) degrade to root-only trust.
    let worktree_paths: Vec<PathBuf> = if project_dir.as_os_str().is_empty() {
        Vec::new()
    } else {
        // `git worktree list` forks a subprocess — never on an async worker.
        let dir = project_dir.clone();
        tokio::task::spawn_blocking(move || match git_worktree_list(&dir) {
            Ok(entries) => entries.into_iter().map(|e| e.path).collect(),
            Err(e) => {
                warn!(
                    project_dir = %dir.display(),
                    error = %e,
                    "git worktree list failed; skipping worktree trust entries",
                );
                Vec::new()
            }
        })
        .await
        .unwrap_or_default()
    };
    let ctx = SetupContext::new(
        hooks_dir.clone(),
        event_sock.clone(),
        project_slug.unwrap_or_default().to_string(),
    )
    .with_project_dir(project_dir)
    .with_home_dir(home_dir)
    .with_worktree_paths(worktree_paths);

    if adapter.supports_native_events() {
        match state.harness_runtimes.plan(harness, &ctx).await {
            Ok(plan) => {
                // The executor writes + chmods files synchronously.
                let report = tokio::task::spawn_blocking(move || SetupExecutor::new().apply(&plan))
                    .await
                    .map_err(|e| format!("setup apply task failed: {e}"))?;
                state.harness_runtimes.invalidate_scan_cache();
                if !report.ok {
                    warn!(harness = ?harness, "setup plan has failed actions");
                }
                if let Err(e) = app.emit("harness-setup-report", &report) {
                    warn!(error=%e, "harness-setup-report emit failed");
                }
            }
            Err(e) => {
                warn!(error=%e, "setup plan failed to build");
                let _ = app.emit(
                    "harness-setup-report",
                    serde_json::json!({
                        "harness": harness,
                        "ok": false,
                        "actions": [],
                        "error": e.to_string(),
                    }),
                );
            }
        }

        let selftest = state.harness_runtimes.selftest(harness, &ctx).await;
        if let Err(e) = app.emit("harness-selftest-report", &selftest) {
            warn!(error=%e, "harness-selftest-report emit failed");
        }
    }

    Ok(())
}

pub fn spawn_harness_launch_refresh<R: Runtime + 'static>(
    app: AppHandle<R>,
    harness: AgentKind,
    project_slug: Option<String>,
    project_dir: PathBuf,
) {
    tauri::async_runtime::spawn(async move {
        let state: tauri::State<'_, AppHandleState> = app.state();
        if let Err(e) =
            prepare_harness_launch(&app, &state, harness, project_slug.as_deref(), project_dir)
                .await
        {
            warn!(
                harness = ?harness,
                error = %e,
                "background harness launch refresh failed"
            );
        }
    });
}
