//! Commands an agent's final reply asks its user to run, and the ways raum
//! runs them for the user.
//!
//! * Detection: [`on_turn_end`], called from the hook drain, reads a turn's
//!   final reply, parses it (`raum_core::suggested_commands`), keeps the
//!   latest suggestion per session and emits `agent:commands-suggested`.
//! * `agent_suggested_commands` — a session's current suggestion, for a pane
//!   that mounts later or a reloaded webview.
//! * `agent_run_suggested` — run them in the harness's own shell escape
//!   (`! <command>`), so the output lands in the agent's context.
//! * `terminal_run_in_shell` — run them in an idle shell pane (a real
//!   terminal: `sudo` and login prompts work there).
//! * `terminal_commands_finished` — whether the shell pane is done with them.
//! * `agent_send_shell_output` — paste what the shell pane printed for them
//!   into the agent's prompt.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, PoisonError};

use raum_core::agent::{AgentKind, AgentState};
use raum_core::agent_state::{extract_harness_session_id, extract_last_assistant_message};
use raum_core::provenance::PromptAuthor;
use raum_core::review::{ConversationMessage, ConversationRole, read_opencode_conversation};
use raum_core::suggested_commands::{self, SuggestedCommand, needs_terminal};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tracing::{debug, warn};

use crate::prompt_delivery::{self, Channel};
use crate::state::AppHandleState;

use super::command_run::{
    CommandSpec, ShellRunRequest, agent_script, describe_commands, validate_commands,
};

/// Tauri event carrying a session's new [`Suggestion`]. An empty `commands`
/// list means the latest reply suggests nothing: drop any card still shown.
pub const COMMANDS_SUGGESTED_EVENT: &str = "agent:commands-suggested";

/// The commands one session's latest reply suggested.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Suggestion {
    pub session_id: String,
    pub harness: AgentKind,
    pub commands: Vec<SuggestedCommand>,
    pub at_ms: u64,
}

#[derive(Debug)]
struct Entry {
    suggestion: Suggestion,
    /// Hash of the reply it came from: Codex reports one turn end up to
    /// three times (Stop hook, notify, OSC 9).
    reply_hash: u64,
}

/// Latest suggestion per session, kept in memory only.
#[derive(Debug, Default)]
pub struct SuggestedCommandsStore {
    inner: Mutex<HashMap<String, Entry>>,
    /// Per session, bumped whenever a new turn starts. A final reply read
    /// asynchronously (OpenCode) is recorded only if no turn started while
    /// it was being read; otherwise its card would show over a newer turn.
    turns: Mutex<HashMap<String, u64>>,
}

impl SuggestedCommandsStore {
    /// The session's current turn, to hand to [`Self::record_for_turn`].
    pub fn turn(&self, session_id: &str) -> u64 {
        self.turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session_id)
            .copied()
            .unwrap_or(0)
    }

    /// A new turn started (or the agent is active again): a reply still
    /// being read for an earlier one is stale.
    pub fn supersede(&self, session_id: &str) {
        *self
            .turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(session_id.to_string())
            .or_default() += 1;
    }

    /// [`Self::record`], unless a turn started since `turn` was taken.
    pub fn record_for_turn(
        &self,
        session_id: &str,
        turn: u64,
        harness: AgentKind,
        reply: &str,
        at_ms: u64,
    ) -> Option<Suggestion> {
        // Holding `turns` across the record keeps a concurrent `supersede`
        // from slipping in between the check and the insert.
        let turns = self.turns.lock().unwrap_or_else(PoisonError::into_inner);
        if turns.get(session_id).copied().unwrap_or(0) != turn {
            return None;
        }
        self.record(session_id, harness, reply, at_ms)
    }

    /// Record `reply` as the session's latest final reply. Returns what to
    /// announce, or `None` when it repeats the reply already recorded.
    pub fn record(
        &self,
        session_id: &str,
        harness: AgentKind,
        reply: &str,
        at_ms: u64,
    ) -> Option<Suggestion> {
        let mut hasher = DefaultHasher::new();
        reply.hash(&mut hasher);
        let reply_hash = hasher.finish();
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner
            .get(session_id)
            .is_some_and(|entry| entry.reply_hash == reply_hash)
        {
            return None;
        }
        let suggestion = Suggestion {
            session_id: session_id.to_string(),
            harness,
            commands: suggested_commands::parse(reply),
            at_ms,
        };
        inner.insert(
            session_id.to_string(),
            Entry {
                suggestion: suggestion.clone(),
                reply_hash,
            },
        );
        Some(suggestion)
    }

    /// The session's current suggestion, if it has commands.
    pub fn get(&self, session_id: &str) -> Option<Suggestion> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(session_id)
            .map(|entry| entry.suggestion.clone())
            .filter(|s| !s.commands.is_empty())
    }

    /// Forget the session's suggestion: a new prompt went in, or the session
    /// is gone. A reply still being read for it is stale too.
    pub fn clear(&self, session_id: &str) {
        self.supersede(session_id);
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(session_id);
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// A session's turn ended: read its final reply and announce the commands it
/// suggests. `payload` is the decoded turn-end payload.
pub(crate) fn on_turn_end<R: Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    kind: AgentKind,
    payload: &serde_json::Value,
) {
    match kind {
        AgentKind::ClaudeCode | AgentKind::Codex => {
            // No text (Codex's OSC 9, an older Claude Code): nothing to say,
            // and nothing to clear either.
            if let Some(reply) = extract_last_assistant_message(kind, payload) {
                announce(app, session_id, kind, &reply, None);
            }
        }
        AgentKind::OpenCode => {
            // OpenCode's idle event carries only ids; the reply is read from
            // the pane's own HTTP server.
            let Some(harness_id) = extract_harness_session_id(kind, payload) else {
                return;
            };
            let app = app.clone();
            let session_id = session_id.to_string();
            // The read can outlast the turn: the user may already have sent
            // the next prompt when it returns.
            let turn = app
                .state::<AppHandleState>()
                .suggested_commands
                .turn(&session_id);
            tauri::async_runtime::spawn(async move {
                let Some(port) = opencode_port(&app, &session_id) else {
                    return;
                };
                match read_opencode_conversation(&harness_id, Some(port)).await {
                    Ok(messages) => {
                        if let Some(reply) = final_reply(&messages) {
                            announce(&app, &session_id, kind, &reply, Some(turn));
                        }
                    }
                    Err(e) => debug!(error = %e, "opencode final reply unavailable"),
                }
            });
        }
        AgentKind::Shell => {}
    }
}

/// `turn`: for a reply read after the fact, the turn it belongs to; it is
/// dropped when another turn has started since.
fn announce<R: Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    kind: AgentKind,
    reply: &str,
    turn: Option<u64>,
) {
    let store = &app.state::<AppHandleState>().suggested_commands;
    let suggestion = match turn {
        Some(turn) => store.record_for_turn(session_id, turn, kind, reply, now_ms()),
        None => store.record(session_id, kind, reply, now_ms()),
    };
    if let Some(suggestion) = suggestion
        && let Err(e) = app.emit(COMMANDS_SUGGESTED_EVENT, &suggestion)
    {
        warn!(error = %e, "{COMMANDS_SUGGESTED_EVENT} emit failed");
    }
}

/// The pinned OpenCode server port of the pane running `session_id`.
fn opencode_port<R: Runtime>(app: &AppHandle<R>, session_id: &str) -> Option<u16> {
    let state = app.state::<AppHandleState>();
    let store = state.config_store.lock().ok()?;
    let sessions = store.read_sessions().ok()?.sessions;
    sessions
        .into_iter()
        .find(|row| row.session_id == session_id)
        .and_then(|row| row.opencode_port)
}

/// The agent's last reply: the assistant messages after the last user or
/// tool entry.
fn final_reply(messages: &[ConversationMessage]) -> Option<String> {
    let start = messages
        .iter()
        .rposition(|m| m.role != ConversationRole::Assistant)
        .map_or(0, |at| at + 1);
    let reply = messages[start..]
        .iter()
        .map(|m| m.text.trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    (!reply.is_empty()).then_some(reply)
}

/// The message that hands a shell run's output to the agent, wrapped in the
/// delivery markers `prompt_delivery::deliver` looks for.
pub(crate) fn output_message(tag: &str, line: &str, output: &str, exit_code: i32) -> String {
    let ticks = line
        .split(|c| c != '`')
        .chain(output.split(|c| c != '`'))
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat((ticks + 1).max(3));
    let body = if output.trim().is_empty() {
        format!("{fence}\n$ {line}\n{fence}\n(no output)")
    } else {
        format!("{fence}\n$ {line}\n{output}\n{fence}")
    };
    format!(
        "[{tag} Output of commands its user ran in a raum shell pane, as you suggested.]\n\
         I ran this in a shell (exit code {exit_code}):\n\n{body}\n[/{tag}]"
    )
}

#[tauri::command]
pub async fn agent_suggested_commands(app: AppHandle, session_id: String) -> Option<Suggestion> {
    let state = app.state::<AppHandleState>();
    // Only a session back at its prompt still has these to offer.
    let live = state
        .agents
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .state_for(&session_id);
    if matches!(live, Some(AgentState::Working | AgentState::Waiting)) {
        return None;
    }
    state.suggested_commands.get(&session_id)
}

fn ensure_agent_ready(state: &AppHandleState, session_id: &str) -> Result<(), String> {
    let live = state
        .agents
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .state_for(session_id);
    match live {
        Some(AgentState::Working) => {
            return Err("the agent is still working; try again once it is done".into());
        }
        Some(AgentState::Waiting) => {
            return Err("the agent is waiting for an answer; answer it first".into());
        }
        _ => {}
    }
    let parked = state
        .event_socket
        .lock()
        .map_err(|_| "could not check for pending agent requests")?
        .as_ref()
        .map_or(0, |h| h.pending.parked_for_session(session_id));
    if parked > 0 {
        return Err("the agent is waiting for a permission answer; answer it first".into());
    }
    Ok(())
}

fn agent_target(
    state: &AppHandleState,
    session_id: &str,
) -> Result<(AgentKind, Option<u16>), String> {
    state
        .config_store
        .lock()
        .map_err(|e| format!("config store lock: {e}"))?
        .read_sessions()
        .map_err(|e| format!("read session state: {e}"))?
        .sessions
        .into_iter()
        .find(|row| row.session_id == session_id && row.kind != AgentKind::Shell)
        .map(|row| (row.kind, row.opencode_port))
        .ok_or_else(|| "the agent's pane is not tracked".into())
}

/// Submit a short shell invocation so the harness can execute multiline
/// source and keep the result in its conversation.
#[tauri::command]
pub async fn agent_run_suggested(
    app: AppHandle,
    session_id: String,
    commands: Vec<CommandSpec>,
) -> Result<(), String> {
    validate_commands(&commands)?;
    if commands.iter().any(|command| needs_terminal(&command.text)) {
        return Err("a command needs a terminal; run it in a shell".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppHandleState>();
        let _delivery = state.command_runs.delivery(&session_id)?;
        ensure_agent_ready(&state, &session_id)?;
        let (kind, _) = agent_target(&state, &session_id)?;
        let (dir, launch) = agent_script(&commands)?;
        // Typed after a `!`; a harness may report it with or without one.
        // The invocation names a fresh script, so the record that goes
        // unused can never match anything else.
        for text in [launch.clone(), format!("!{launch}")] {
            prompt_delivery::record_delivery(
                &state.deliveries,
                &session_id,
                PromptAuthor::Raum,
                &text,
            );
        }
        prompt_delivery::deliver_shell_escape(&state.tmux, &session_id, kind, &launch, || {
            ensure_agent_ready(&state, &session_id)
        })?;
        // The script removes itself after the harness runs it, which can
        // happen shortly after this IPC call returns.
        let _ = dir.keep();
        Ok(())
    })
    .await
    .map_err(|e| format!("run task failed: {e}"))?
}

#[tauri::command]
pub async fn terminal_run_in_shell(
    app: AppHandle,
    session_id: String,
    run: ShellRunRequest,
) -> Result<(), String> {
    let state = app.state::<AppHandleState>();
    let tmux = state.tmux.clone();
    let runs = state.command_runs.clone();
    tauri::async_runtime::spawn_blocking(move || runs.start(&tmux, &session_id, run, false))
        .await
        .map_err(|e| format!("run task failed: {e}"))?
}

#[tauri::command]
pub async fn terminal_commands_finished(
    app: AppHandle,
    session_id: String,
    run_id: String,
) -> Result<bool, String> {
    let state = app.state::<AppHandleState>();
    let run = state.command_runs.get(&session_id, &run_id)?;
    let tmux = state.tmux.clone();
    tauri::async_runtime::spawn_blocking(move || run.finished(&tmux, &session_id))
        .await
        .map_err(|e| format!("finished check failed: {e}"))?
}

/// Forward the recorded output of exactly the shell run shown on the card.
#[tauri::command]
pub async fn agent_send_shell_output(
    app: AppHandle,
    agent_session_id: String,
    shell_session_id: String,
    run_id: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppHandleState>();
        let _delivery = state.command_runs.delivery(&agent_session_id)?;
        ensure_agent_ready(&state, &agent_session_id)?;
        let (kind, port) = agent_target(&state, &agent_session_id)?;
        let channel = match (kind, port) {
            (AgentKind::OpenCode, Some(port)) => Channel::OpenCodeHttp(port),
            _ => Channel::TmuxPaste,
        };
        let run = state.command_runs.get(&shell_session_id, &run_id)?;
        if run.request().agent_session_id != agent_session_id {
            return Err("that run belongs to a different agent".into());
        }
        if !run.finished(&state.tmux, &shell_session_id)? {
            return Err("the command is still running".into());
        }
        let output = run.output()?;
        let tag = prompt_delivery::delivery_tag();
        let line = describe_commands(&run.request().commands);
        let message = output_message(&tag, &line, &output, run.exit_code()?);
        prompt_delivery::record_delivery(
            &state.deliveries,
            &agent_session_id,
            PromptAuthor::Raum,
            &message,
        );
        prompt_delivery::deliver_to_agent(
            &state.tmux,
            &agent_session_id,
            &message,
            &tag,
            channel,
            kind,
            || ensure_agent_ready(&state, &agent_session_id),
        )
    })
    .await
    .map_err(|e| format!("send task failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use raum_core::suggested_commands::CommandOrigin;

    #[test]
    fn the_store_announces_each_reply_once_and_forgets_on_clear() {
        let store = SuggestedCommandsStore::default();
        let reply = "Run `! make install` yourself.";
        let first = store
            .record("s1", AgentKind::ClaudeCode, reply, 1)
            .expect("first report");
        assert_eq!(first.commands.len(), 1);
        assert_eq!(first.commands[0].origin, CommandOrigin::Bang);
        // Codex reports one turn end up to three times.
        assert!(
            store
                .record("s1", AgentKind::ClaudeCode, reply, 2)
                .is_none()
        );
        assert_eq!(store.get("s1").map(|s| s.at_ms), Some(1));

        // A new prompt clears it; the same reply in a later turn is news.
        store.clear("s1");
        assert!(store.get("s1").is_none());
        assert!(
            store
                .record("s1", AgentKind::ClaudeCode, reply, 3)
                .is_some()
        );
    }

    /// OpenCode's reply is read after its turn ended. When the user has
    /// started the next turn by then, the card would sit over that turn.
    #[test]
    fn a_reply_read_after_the_next_turn_started_is_dropped() {
        let store = SuggestedCommandsStore::default();
        let reply = "```sh\nmake\n```";
        let turn = store.turn("s1");
        store.supersede("s1");
        assert!(
            store
                .record_for_turn("s1", turn, AgentKind::OpenCode, reply, 1)
                .is_none()
        );
        assert!(store.get("s1").is_none());
        // Read within its own turn, it is announced.
        let turn = store.turn("s1");
        assert!(
            store
                .record_for_turn("s1", turn, AgentKind::OpenCode, reply, 2)
                .is_some()
        );
        // A new prompt (clear) also outdates a read still in flight.
        let turn = store.turn("s2");
        store.clear("s2");
        assert!(
            store
                .record_for_turn("s2", turn, AgentKind::OpenCode, reply, 3)
                .is_none()
        );
    }

    #[test]
    fn a_reply_without_commands_replaces_the_last_suggestion() {
        let store = SuggestedCommandsStore::default();
        store.record("s1", AgentKind::Codex, "```sh\nmake\n```", 1);
        let next = store
            .record("s1", AgentKind::Codex, "All done.", 2)
            .expect("announced, so the card goes away");
        assert!(next.commands.is_empty());
        assert!(store.get("s1").is_none());
    }

    #[test]
    fn the_final_reply_is_the_trailing_assistant_text() {
        let msg = |role, text: &str| ConversationMessage {
            role,
            text: text.to_string(),
        };
        let messages = vec![
            msg(ConversationRole::User, "fix it"),
            msg(ConversationRole::Assistant, "Looking."),
            msg(ConversationRole::Tool, "bash: make"),
            msg(ConversationRole::Assistant, "Run this:"),
            msg(ConversationRole::Assistant, "```sh\nmake\n```"),
        ];
        assert_eq!(
            final_reply(&messages).as_deref(),
            Some("Run this:\n\n```sh\nmake\n```")
        );
        assert!(final_reply(&messages[..3]).is_none());
    }

    #[test]
    fn the_output_message_carries_the_delivery_markers() {
        let message = output_message("raum-msg-abcdef", "make", "ok", 0);
        assert!(message.starts_with("[raum-msg-abcdef "));
        assert!(message.ends_with("[/raum-msg-abcdef]"));
        assert!(message.contains("$ make\nok"));
        assert!(output_message("t", "true", "", 0).contains("(no output)"));
    }
}
