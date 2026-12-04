//! Per-session [`TerminalEntry`] handle, IPC argument types, and the
//! event emitters that broadcast registry changes to the webview.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use raum_core::AgentKind;
use raum_core::harness::ModelOverride;
use raum_core::provenance::PromptAuthor;
use raum_tmux::{ControlBridgeHandle, PaneContext};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime};
use tokio::task::JoinHandle;

use super::registry::TerminalListItem;
use super::{
    AGENT_SESSION_REMOVED_EVENT, TERMINAL_PANE_CONTEXT_CHANGED_EVENT,
    TERMINAL_SESSION_REMOVED_EVENT, TERMINAL_SESSION_UPSERTED_EVENT,
};

/// Per-session handles kept alive for the duration of the terminal. Dropping
/// the entry kills the attached tmux client and frees its OS threads.
pub struct TerminalEntry {
    pub session_id: String,
    pub project_slug: Option<String>,
    pub worktree_id: Option<String>,
    pub kind: AgentKind,
    pub created_unix: u64,
    /// Attached control-mode tmux client. Cloning the handle is cheap (Arc
    /// bump); the bridge tears down when the last clone drops.
    pub bridge: ControlBridgeHandle,
    /// Set before intentionally tearing down/replacing this bridge.
    /// Reader/coalescer threads may still flush a short tail after
    /// `shutdown_silent`; this drops stale bytes before they reach the
    /// session's terminal.
    pub bridge_output_cancelled: Arc<AtomicBool>,
    /// Polls `pane_dead` every 300 ms and emits `terminal:process-exited` when
    /// the shell/harness exits naturally (Ctrl-D / Ctrl-C). Aborted by
    /// `terminal_kill` so a manual close never fires a spurious overlay event.
    pub monitor_task: Option<JoinHandle<()>>,
    /// Debounced tmux pane-context watcher for harness tabs. Emits
    /// `terminal-pane-context-changed` when the harness updates its pane or
    /// window title. Aborted alongside the bridge on explicit kill/remove and
    /// replaced on reattach so the bridge's data callback always talks to a
    /// live watcher.
    pub context_task: Option<JoinHandle<()>>,
}

impl TerminalEntry {
    #[must_use]
    pub fn list_item(&self) -> TerminalListItem {
        TerminalListItem {
            session_id: self.session_id.clone(),
            project_slug: self.project_slug.clone(),
            worktree_id: self.worktree_id.clone(),
            kind: self.kind,
            created_unix: self.created_unix,
            dead: false,
            recoverable_after_reboot: false,
        }
    }
}

impl std::fmt::Debug for TerminalEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalEntry")
            .field("session_id", &self.session_id)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Deserialize)]
pub struct SpawnArgs {
    pub project_slug: Option<String>,
    pub worktree_id: Option<String>,
    pub kind: AgentKind,
    /// Working directory for the tmux session. Usually the worktree root.
    pub cwd: Option<PathBuf>,
    /// Initial pane width in columns: the size the pane's native terminal
    /// reported, or the frontend's measure of the pane before it has one.
    /// When both `cols` and `rows` are provided we size the tmux pane before
    /// spawning the harness so its first paint lands at the real dimensions;
    /// absent, the session starts at tmux's default size.
    pub cols: Option<u32>,
    pub rows: Option<u32>,
    /// Optional initial prompt appended to the harness launch command. Used
    /// only by the cross-harness review feature today; the frontend never
    /// passes this for user-driven spawns.
    #[serde(default)]
    pub initial_prompt: Option<String>,
    /// Who wrote `initial_prompt`: `doppel` for a card's launch, otherwise
    /// raum (a commit or review brief). Nothing the frontend sends makes it
    /// the developer's typing.
    #[serde(default)]
    pub prompt_author: Option<PromptAuthor>,
    /// Optional one-shot model + effort override layered on top of the
    /// user's global `extra_flags`. Only set by the cross-review picker.
    /// User-pinned conflicting flags in `extra_flags` win.
    #[serde(default)]
    pub model_override: Option<ModelOverride>,
    /// Shell panes only: launch a managed run in this pane.
    #[serde(default)]
    pub(crate) initial_run: Option<crate::commands::agent::ShellRunRequest>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReattachArgs {
    pub session_id: String,
    pub kind: AgentKind,
    pub project_slug: Option<String>,
    pub worktree_id: Option<String>,
    /// The frontend's measure of the pane — tmux's window is sized to it
    /// before the bridge opens, so its first frame lands at the real
    /// geometry without a follow-up SIGWINCH cascade. A session the native
    /// grid draws uses its native terminal's reported size instead. Absent
    /// (a pane never laid out, e.g. another project's): tmux keeps the size
    /// it has, no resize and no repaint bounce.
    pub cols: Option<u32>,
    pub rows: Option<u32>,
    /// Compatibility-only repair mode. Public frontend reattach calls leave
    /// this false so `terminal_reattach` is bridge-only; recovery wrappers set
    /// it to attach/register a fresh bridge first, then run the harness
    /// provider resume command through the live bridge.
    #[serde(default)]
    pub resume_after_attach: bool,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ReconnectHistoryStatus {
    LiveBridge,
    ProviderReplay,
    Unavailable,
    /// tmux did not answer in time: nothing is known about the session,
    /// which may well be running. Not "exited", not "gone" (Contract 9 (d)).
    TmuxTimeout,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconnectResult {
    pub session_id: String,
    pub history_status: ReconnectHistoryStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl ReconnectResult {
    pub(super) fn live_bridge(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            history_status: ReconnectHistoryStatus::LiveBridge,
            message: None,
        }
    }

    pub(super) fn provider_replay(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            history_status: ReconnectHistoryStatus::ProviderReplay,
            message: None,
        }
    }

    /// tmux did not answer within its budget (`TmuxError::Timeout`): the
    /// pane keeps its session and offers to try again; it must not show an
    /// exit, relaunch or spawn anything.
    pub(super) fn tmux_timeout(session_id: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            history_status: ReconnectHistoryStatus::TmuxTimeout,
            message: Some(message.into()),
        }
    }

    /// Structured "unavailable, but the conversation is still recoverable"
    /// result — the only `Unavailable` there is. Returned instead of a bare
    /// `Err` when a tracked session's in-place resume could not commit
    /// (stale/pruned harness id, resume command exited during the grace
    /// window) so the frontend keeps the pane on its session behind the
    /// Recover overlay (its terminal shows the stored snapshot) rather than
    /// spawning a fresh empty chat that abandons the persisted
    /// `harness_session_id`.
    pub(super) fn unavailable_recoverable(
        session_id: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            history_status: ReconnectHistoryStatus::Unavailable,
            message: Some(message.into()),
        }
    }
}

/// Return the pane metadata the frontend uses to derive tab labels. Shell
/// tabs care about `current_command` + `current_path`; harness tabs also use
/// tmux's `pane_title` / `window_name` when the inner CLI publishes them.
/// Errors resolve to empty fields so a transient tmux hiccup doesn't wipe the
/// displayed label.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PaneContextPayload {
    pub current_command: String,
    pub current_path: String,
    pub pane_title: String,
    pub window_name: String,
}

impl From<PaneContext> for PaneContextPayload {
    fn from(ctx: PaneContext) -> Self {
        Self {
            current_command: ctx.current_command,
            current_path: ctx.current_path,
            pane_title: ctx.pane_title,
            window_name: ctx.window_name,
        }
    }
}

#[derive(Debug, Serialize)]
pub(super) struct SessionRemovedPayload {
    pub(super) session_id: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct PaneContextChangedPayload {
    pub(super) session_id: String,
    pub(super) current_command: String,
    pub(super) current_path: String,
    pub(super) pane_title: String,
    pub(super) window_name: String,
}

impl PaneContextChangedPayload {
    fn from_parts(session_id: &str, ctx: PaneContextPayload) -> Self {
        Self {
            session_id: session_id.to_string(),
            current_command: ctx.current_command,
            current_path: ctx.current_path,
            pane_title: ctx.pane_title,
            window_name: ctx.window_name,
        }
    }
}

pub(crate) fn emit_terminal_session_upserted<R: Runtime>(
    app: &AppHandle<R>,
    item: &TerminalListItem,
) {
    if let Err(e) = app.emit(TERMINAL_SESSION_UPSERTED_EVENT, item) {
        tracing::warn!(error = %e, session_id = %item.session_id, "terminal-session-upserted emit failed");
    }
}

pub(super) fn emit_terminal_session_removed<R: Runtime>(app: &AppHandle<R>, session_id: &str) {
    let payload = SessionRemovedPayload {
        session_id: session_id.to_string(),
    };
    if let Err(e) = app.emit(TERMINAL_SESSION_REMOVED_EVENT, &payload) {
        tracing::warn!(error = %e, session_id = %session_id, "terminal-session-removed emit failed");
    }
}

pub(super) fn emit_terminal_pane_context_changed<R: Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    ctx: PaneContextPayload,
) {
    let payload = PaneContextChangedPayload::from_parts(session_id, ctx);
    if let Err(e) = app.emit(TERMINAL_PANE_CONTEXT_CHANGED_EVENT, &payload) {
        tracing::warn!(
            error = %e,
            session_id = %session_id,
            "terminal-pane-context-changed emit failed"
        );
    }
}

pub(super) fn emit_agent_session_removed<R: Runtime>(app: &AppHandle<R>, session_id: &str) {
    let payload = SessionRemovedPayload {
        session_id: session_id.to_string(),
    };
    if let Err(e) = app.emit(AGENT_SESSION_REMOVED_EVENT, &payload) {
        tracing::warn!(error = %e, session_id = %session_id, "agent-session-removed emit failed");
    }
}

pub(super) fn shutdown_removed_entry(mut entry: TerminalEntry, abort_monitor: bool) {
    if abort_monitor {
        if let Some(monitor) = entry.monitor_task.take() {
            monitor.abort();
        }
    } else {
        let _ = entry.monitor_task.take();
    }
    if let Some(context) = entry.context_task.take() {
        context.abort();
    }
    entry.bridge_output_cancelled.store(true, Ordering::SeqCst);
    entry.bridge.shutdown_silent();
}
