//! Tauri command surface, split per feature so each Wave can own its own file.
//!
//! All commands are registered via `register` in `src-tauri/src/lib.rs`.

pub mod agent;
pub mod agent_hydrate;
pub mod cli;
pub mod config;
pub mod devtools;
pub mod doppel;
pub mod files;
pub mod git_watcher;
pub mod github;
pub mod harness;
pub mod harness_runtime;
pub mod hotkeys;
pub mod lifecycle;
pub mod notifications;
pub(crate) mod notify_watch;
pub mod permission;
pub mod project;
pub mod review;
pub mod search;
pub mod server_restart;
pub mod session_ref;
pub mod terminal;
pub mod tmux_health;
pub mod updater;
pub mod usage;
pub mod webview_health;
pub mod worktree;
pub mod worktree_progress;

// Each submodule's `#[tauri::command]` items are referenced fully-qualified from
// `lib.rs::generate_handler!`, so we only re-export the small + small surfaces
// that still consume the wildcard form.
pub use config::*;
pub use hotkeys::*;
pub use worktree::*;

#[tauri::command]
pub fn ping() -> &'static str {
    "pong"
}
