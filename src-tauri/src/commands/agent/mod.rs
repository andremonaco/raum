//! Agent commands (§7). Owned by Wave 2C.
//!
//! Exposes:
//!
//! * `agent_list()` — registered adapters + currently-tracked session states.
//! * `agent_state(session_id)` — current state + persisted `entered_at_ms` /
//!   `acked` metadata for a tracked session.
//! * `agent_ack_state(session_id)` — record that the user saw a completion so
//!   it stays quiet across a webview reload / app restart.
//!
//! State propagation: the state machine in `raum-core::agent_state` publishes
//! `AgentStateChanged` records onto a tokio broadcast channel owned by
//! `AppHandleState`. A background task (registered on first use) re-emits those
//! records to the webview via `app.emit("agent-state-changed", …)`.
//!
//! The existing consumer of `raum_core::AgentAdapter` continues to use it via
//! the Phase-2 deprecation shim; `#![allow(deprecated)]` keeps the callsite
//! warning-free until the src-tauri migration to the split trait surface
//! completes in a follow-up change.
#![allow(deprecated)]

mod command_run;
mod diagnostics;
mod helpers;
mod models;
mod persistence;
mod query;
mod registry;
mod runtime;
mod screen;
mod silence;
mod spawn;
mod suggest;

#[cfg(test)]
pub(crate) mod tests;

pub(crate) use command_run::{CommandRuns, ShellRunRequest};
pub use diagnostics::harness_selftest;
pub use helpers::{cleanup_harness_session, resolve_project_dir};
pub use models::{ModelsCache, list_harness_models, list_harness_models_refresh};
pub use persistence::infer_reattach_hook_fallback;
pub use query::{agent_ack_state, agent_list, agent_snapshot, agent_state};
pub use registry::{AgentEventBus, AgentRegistry};
pub use runtime::{
    RegisterOptions, drive_event_socket, ensure_bridge_running, prepare_harness_launch_fast_async,
    register_harness_session_runtime, register_harness_session_runtime_opts,
};
pub use screen::spawn_screen_watch;
pub use silence::spawn_silence_tick;
pub use spawn::spawn_harness_launch_refresh;
pub use suggest::{
    SuggestedCommandsStore, agent_run_suggested, agent_send_shell_output, agent_suggested_commands,
    terminal_commands_finished, terminal_run_in_shell,
};

// `#[tauri::command]` expands to a sibling `__cmd__<name>` module next to
// the function. `lib.rs` references each command as
// `commands::agent::<name>`, which makes Tauri's `generate_handler!` macro
// look up `commands::agent::__cmd__<name>` — so the dispatcher modules
// must be re-exported from this `mod.rs` alongside their public function.
#[doc(hidden)]
pub use diagnostics::__cmd__harness_selftest;
pub use diagnostics::__tauri_command_name_harness_selftest;
#[doc(hidden)]
pub use models::{__cmd__list_harness_models, __cmd__list_harness_models_refresh};
pub use models::{
    __tauri_command_name_list_harness_models, __tauri_command_name_list_harness_models_refresh,
};
#[doc(hidden)]
pub use query::{
    __cmd__agent_ack_state, __cmd__agent_list, __cmd__agent_snapshot, __cmd__agent_state,
};
pub use query::{
    __tauri_command_name_agent_ack_state, __tauri_command_name_agent_list,
    __tauri_command_name_agent_snapshot, __tauri_command_name_agent_state,
};
#[doc(hidden)]
pub use suggest::{
    __cmd__agent_run_suggested, __cmd__agent_send_shell_output, __cmd__agent_suggested_commands,
    __cmd__terminal_commands_finished, __cmd__terminal_run_in_shell,
};
pub use suggest::{
    __tauri_command_name_agent_run_suggested, __tauri_command_name_agent_send_shell_output,
    __tauri_command_name_agent_suggested_commands, __tauri_command_name_terminal_commands_finished,
    __tauri_command_name_terminal_run_in_shell,
};
