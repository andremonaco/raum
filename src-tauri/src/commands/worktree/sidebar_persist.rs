//! Sidebar-only persistence: §9.7 sidebar width, round-tripped through
//! `ConfigStore` so it survives restarts.

use crate::state::AppHandleState;

/// §9.7 — persist the sidebar width drag handle into
/// `config.toml.sidebar.width_px`. The frontend already debounces drag events;
/// this command is a direct read-modify-write.
///
/// Width is clamped to `[160, 800]` to defend against accidental "drag to
/// 0" states that would render the sidebar invisible and unrecoverable
/// without editing config.toml by hand.
#[tauri::command(async)]
pub fn config_set_sidebar_width(
    state: tauri::State<'_, AppHandleState>,
    width: u32,
) -> Result<u32, String> {
    let clamped = width.clamp(160, 800);
    let store = state.config_store.lock().map_err(|e| e.to_string())?;
    let mut cfg = store.read_config().map_err(|e| format!("read: {e}"))?;
    cfg.sidebar.width_px = clamped;
    store
        .write_config(&cfg)
        .map_err(|e| format!("write: {e}"))?;
    Ok(clamped)
}
