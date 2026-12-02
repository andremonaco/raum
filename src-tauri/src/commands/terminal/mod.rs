//! Terminal commands: the tmux surface the webview drives (spawn, reattach,
//! respawn and self-heal, kill, list, keys, capture). Every session is drawn
//! by the native grid (`native_term.rs`); nothing here sends a session's
//! output to the webview.
//!
//! Pane I/O runs through a control-mode tmux client (`tmux -C
//! attach-session`, see `raum_tmux::control`): tmux streams the raw bytes the
//! pane's program wrote, losslessly, to the native terminal that draws the
//! session. Each session's tmux `history-limit` is
//! [`raum_core::config::TMUX_HISTORY_LIMIT`].

pub(crate) mod background;
mod bridge;
mod entry;
mod external;
mod helpers;
mod io;
mod kill;
mod query;
mod reattach;
mod reconcile;
mod registry;
mod relocate;
mod resize;
mod respawn;
mod spawn;

#[cfg(test)]
mod tests;

pub(super) const TERMINAL_SESSION_UPSERTED_EVENT: &str = "terminal-session-upserted";
pub(super) const TERMINAL_SESSION_REMOVED_EVENT: &str = "terminal-session-removed";
pub(super) const TERMINAL_PANE_CONTEXT_CHANGED_EVENT: &str = "terminal-pane-context-changed";
pub(super) const AGENT_SESSION_REMOVED_EVENT: &str = "agent-session-removed";
pub(super) const PANE_CONTEXT_DEBOUNCE_MS: u64 = 150;
pub(super) const PANE_CONTEXT_IDLE_REFRESH_MS: u64 = 5_000;

// Public surface — the same names that used to live at the root of
// `commands::terminal` so `lib.rs`, `agent_hydrate.rs`, `worktree.rs`,
// `project.rs`, and `state.rs` keep resolving without edits.
pub(crate) use background::spawn_background;
pub use background::terminal_spawn_background;
pub(crate) use entry::emit_terminal_session_upserted;
pub use external::terminal_open_external;
pub(crate) use helpers::now_unix_millis;
pub(crate) use io::{KeyReader, Keystrokes, before_keystrokes};
pub use io::{terminal_paste_paths, terminal_send_keys};
pub use kill::terminal_kill;
pub(crate) use kill::{kill_session_inner, sessions_for_project, sessions_for_worktree};
pub use query::{
    terminal_capture_history, terminal_list, terminal_pane_context, terminal_pane_context_batch,
};
pub use reattach::terminal_reattach;
pub(crate) use reconcile::reconcile_inner;
pub use reconcile::terminal_reconcile;
pub use registry::{GhostEntry, TerminalListItem, TerminalRegistry};
pub use relocate::SessionCwdTracker;
pub(crate) use relocate::{observe_hook_cwd, on_worktree_created};
pub(crate) use resize::resize_session;
pub use respawn::{terminal_respawn_dead, terminal_self_heal};
pub use spawn::terminal_spawn;

// `#[tauri::command]` expands to a sibling `__cmd__<name>` module next to
// the function. `lib.rs` references each command as
// `commands::terminal::<name>`, which makes Tauri's `generate_handler!` macro
// look up `commands::terminal::__cmd__<name>` — so the dispatcher modules
// must be re-exported from this `mod.rs` alongside their public function.
#[doc(hidden)]
pub use background::__cmd__terminal_spawn_background;
pub use background::__tauri_command_name_terminal_spawn_background;
#[doc(hidden)]
pub use external::__cmd__terminal_open_external;
#[doc(hidden)]
pub use external::__tauri_command_name_terminal_open_external;
#[doc(hidden)]
pub use io::{__cmd__terminal_paste_paths, __cmd__terminal_send_keys};
pub use io::{__tauri_command_name_terminal_paste_paths, __tauri_command_name_terminal_send_keys};
#[doc(hidden)]
pub use kill::__cmd__terminal_kill;
pub use kill::__tauri_command_name_terminal_kill;
#[doc(hidden)]
pub use query::{
    __cmd__terminal_capture_history, __cmd__terminal_list, __cmd__terminal_pane_context,
    __cmd__terminal_pane_context_batch,
};
pub use query::{
    __tauri_command_name_terminal_capture_history, __tauri_command_name_terminal_list,
    __tauri_command_name_terminal_pane_context, __tauri_command_name_terminal_pane_context_batch,
};
#[doc(hidden)]
pub use reattach::__cmd__terminal_reattach;
pub use reattach::__tauri_command_name_terminal_reattach;
#[doc(hidden)]
pub use reconcile::__cmd__terminal_reconcile;
pub use reconcile::__tauri_command_name_terminal_reconcile;
#[doc(hidden)]
pub use respawn::{__cmd__terminal_respawn_dead, __cmd__terminal_self_heal};
pub use respawn::{
    __tauri_command_name_terminal_respawn_dead, __tauri_command_name_terminal_self_heal,
};
#[doc(hidden)]
pub use spawn::__cmd__terminal_spawn;
pub use spawn::__tauri_command_name_terminal_spawn;
