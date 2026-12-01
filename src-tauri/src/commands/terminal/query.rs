//! Read-only queries: list known sessions, fetch tmux pane context.

use std::collections::HashMap;

use crate::state::AppHandleState;

use super::entry::PaneContextPayload;
use super::registry::TerminalListItem;

#[tauri::command]
pub fn terminal_list(
    state: tauri::State<'_, AppHandleState>,
) -> Result<Vec<TerminalListItem>, String> {
    let reg = state
        .terminals
        .lock()
        .map_err(|e| format!("terminals lock: {e}"))?;
    Ok(reg.list())
}

#[tauri::command]
pub async fn terminal_pane_context(
    state: tauri::State<'_, AppHandleState>,
    session_id: String,
) -> Result<PaneContextPayload, String> {
    let tmux = state.tmux.clone();
    let res = tokio::task::spawn_blocking(move || tmux.pane_context(&session_id))
        .await
        .map_err(|e| format!("spawn_blocking join: {e}"))?;
    Ok(res.unwrap_or_default().into())
}

/// Older scrollback for the on-demand history load (see
/// `TmuxManager::capture_pane_history`). `None` while the pane is alt-screen.
#[tauri::command]
pub async fn terminal_capture_history(
    state: tauri::State<'_, AppHandleState>,
    session_id: String,
    lines: u32,
) -> Result<Option<String>, String> {
    let tmux = state.tmux.clone();
    let res = tokio::task::spawn_blocking(move || tmux.capture_pane_history(&session_id, lines))
        .await
        .map_err(|e| format!("spawn_blocking join: {e}"))?
        .map_err(|e| e.to_string())?;
    Ok(res.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
}

/// The frontend dropped this session's terminal (pane hidden long enough to be
/// parked): stop sending it output. Resolves `false` when the session has no
/// live bridge, in which case the caller must keep its terminal. Un-parking is
/// `terminal_reattach` — see `OutputDelivery`.
#[tauri::command]
pub fn terminal_park(state: tauri::State<'_, AppHandleState>, session_id: String) -> bool {
    let live = state
        .terminals
        .lock()
        .is_ok_and(|registry| registry.get_bridge(&session_id).is_some());
    live && state.output_delivery.park(&session_id)
}

#[tauri::command]
pub async fn terminal_pane_context_batch(
    state: tauri::State<'_, AppHandleState>,
    session_ids: Vec<String>,
) -> Result<HashMap<String, PaneContextPayload>, String> {
    let tmux = state.tmux.clone();
    let res = tokio::task::spawn_blocking(move || {
        // One `list-panes -a` for the whole socket instead of a
        // `display-message` fork per requested session.
        let mut all = tmux.pane_context_all().unwrap_or_default();
        let mut out = HashMap::with_capacity(session_ids.len());
        for session_id in session_ids {
            let ctx = all.remove(&session_id).unwrap_or_default();
            out.insert(session_id, ctx.into());
        }
        out
    })
    .await
    .map_err(|e| format!("spawn_blocking join: {e}"))?;
    Ok(res)
}
