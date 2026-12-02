//! `resize_session`: size a session's tmux window to its native terminal
//! (`native_term.rs` calls it on the terminal's `resize` events and around
//! seeds). Every session runs `window-size manual`, so the server-side
//! `resize-window` is the whole operation — the control client attached to
//! it is sizeless.

use std::sync::Arc;

use raum_tmux::{ControlBridgeHandle, TmuxManager};

use crate::state::AppHandleState;

use super::helpers::{clamp_pty_dims, resize_lock_for};

/// `resize-window` for one pane, over the pane's live control client.
///
/// A divider drag resizes at pointer-move rate — as a subprocess each one is
/// a `tmux` fork plus a socket handshake. The control client is already attached and tmux
/// applies its commands in stdin order, so the same `resize-window` costs a
/// line on an open pipe (and doesn't wait for the reply — see
/// `ControlBridgeHandle::resize_window`). Any control-path failure
/// (torn-down client, dead stdin) falls back to the subprocess.
async fn resize_window(
    tmux: &Arc<TmuxManager>,
    bridge: &ControlBridgeHandle,
    session_id: &str,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let tmux = tmux.clone();
    let bridge = bridge.clone();
    let id = session_id.to_string();
    tokio::task::spawn_blocking(move || {
        match bridge.resize_window(u32::from(cols), u32::from(rows)) {
            Ok(()) => return Ok(()),
            Err(e) => tracing::debug!(
                session_id = %id,
                error = %e,
                "control-mode resize-window failed; falling back to the tmux CLI",
            ),
        }
        tmux.resize(&id, u32::from(cols), u32::from(rows))
            .map_err(|e| format!("tmux resize: {e}"))
    })
    .await
    .map_err(|e| format!("spawn_blocking join: {e}"))?
}

/// Resize `session_id`'s tmux window to `cols` x `rows`. Serialized per
/// session (the resize lock) so a live drag cannot interleave with
/// startup/recovery attach geometry.
pub(crate) async fn resize_session(
    state: &AppHandleState,
    session_id: &str,
    cols: u32,
    rows: u32,
) -> Result<(), String> {
    let session_id = session_id.to_string();
    let resize_lock = resize_lock_for(state, &session_id)?;
    let _resize_guard = resize_lock.lock().await;
    let bridge = {
        let reg = state
            .terminals
            .lock()
            .map_err(|e| format!("terminals lock: {e}"))?;
        reg.get_bridge(&session_id)
    };
    let Some(bridge) = bridge else {
        return Err("not-found".to_string());
    };
    let (c, r) = clamp_pty_dims(cols, rows);
    resize_window(&state.tmux, &bridge, &session_id, c, r).await
}
