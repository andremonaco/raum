//! The per-harness selftest command surfaced by the Harness Health panel.

use std::path::PathBuf;

use raum_core::agent::AgentKind;
use raum_core::harness::setup::SetupContext;
use raum_core::paths;
use tauri::{AppHandle, Emitter, Runtime};
use tracing::warn;

use super::helpers::resolve_project_dir;
use crate::state::AppHandleState;

/// Phase 6 — Tauri command that runs the harness selftest on demand
/// (bound to the "Run again" button in the Harness Health panel).
/// Emits `harness-selftest-report` with the result so the frontend
/// store subscribes once rather than juggling response values.
#[tauri::command]
pub async fn harness_selftest<R: Runtime>(
    app: AppHandle<R>,
    state: tauri::State<'_, AppHandleState>,
    harness: AgentKind,
    project_slug: Option<String>,
    worktree_id: Option<String>,
) -> Result<raum_core::harness::SelftestReport, String> {
    let slug = project_slug.unwrap_or_default();
    let project_dir = resolve_project_dir(&state, Some(&slug), worktree_id.as_deref());
    let home_dir = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
    let ctx = SetupContext::new(paths::hooks_dir(), paths::event_socket_path(), slug)
        .with_project_dir(project_dir)
        .with_home_dir(home_dir);
    let report = state.harness_runtimes.selftest(harness, &ctx).await;
    if let Err(e) = app.emit("harness-selftest-report", &report) {
        warn!(error=%e, "harness-selftest-report emit failed");
    }
    Ok(report)
}
