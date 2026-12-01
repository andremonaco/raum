//! Whole-conversation readers, keyed by the harness's own session id.
//!
//! The sibling readers in this module extract **user prompts only**, scoped
//! by worktree cwd. Session references (`raum://<harness>/<id>`, see
//! [`crate::session_ref`]) need the other half: given nothing but the id, read
//! what was said on *both* sides so an agent in another pane can catch up.
//!
//! Every harness is normalised to the same flat list of
//! [`ConversationMessage`]s: user text, assistant text, and one-line tool-call
//! summaries. Thinking blocks, tool *results*, sub-agent sidechains and
//! harness-injected context are dropped — they are noise for a reader that
//! wants to know what the session is about.
//!
//! Sources:
//!   * Claude Code — `~/.claude/projects/<any>/<id>.jsonl`
//!   * Codex — `~/.codex/sessions/<Y>/<M>/<D>/rollout-…-<id>.jsonl`
//!   * OpenCode — the pane's pinned HTTP server when it is up, otherwise the
//!     `opencode export` CLI (there is no per-session file on disk).

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use super::{claude, codex, codex_transcript_path_for_id};
use crate::agent::AgentKind;

/// Longest one-line tool summary. Tool inputs (file bodies, patches) can be
/// megabytes; the reader only needs to know *what* was called.
const MAX_TOOL_SUMMARY_CHARS: usize = 160;

/// HTTP budget for the OpenCode message fetch. Looser than the snap-overlay
/// budget: this runs from a CLI an agent is waiting on, not a UI frame.
const OPENCODE_HTTP_TIMEOUT: Duration = Duration::from_secs(5);

/// Budget for `opencode export`, which loads the session out of its local
/// store and prints it as JSON.
const OPENCODE_EXPORT_TIMEOUT: Duration = Duration::from_secs(20);

/// Who produced a [`ConversationMessage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConversationRole {
    User,
    Assistant,
    /// A tool call made by the assistant, summarised to one line.
    Tool,
}

/// One entry of a normalised harness conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConversationMessage {
    pub role: ConversationRole,
    pub text: String,
}

impl ConversationMessage {
    fn new(role: ConversationRole, text: impl Into<String>) -> Self {
        Self {
            role,
            text: text.into(),
        }
    }
}

/// Read a Claude Code or Codex conversation straight from the harness's
/// transcript on disk.
///
/// # Errors
/// Returns a human-readable message when the kind has no on-disk transcript
/// or no transcript exists for `id`.
pub fn read_conversation_from_disk(
    kind: AgentKind,
    id: &str,
    home_dir: &Path,
) -> Result<Vec<ConversationMessage>, String> {
    match kind {
        AgentKind::ClaudeCode => {
            let path = claude_transcript_path_by_id(home_dir, id).ok_or_else(|| {
                format!("no Claude Code transcript found for session {id} under ~/.claude/projects")
            })?;
            Ok(parse_claude_conversation(&path))
        }
        AgentKind::Codex => {
            let path = codex_transcript_path_for_id(home_dir, home_dir, id).ok_or_else(|| {
                format!("no Codex rollout found for session {id} under ~/.codex/sessions")
            })?;
            Ok(parse_codex_conversation(&path))
        }
        AgentKind::OpenCode => Err("OpenCode sessions are not stored as files".to_string()),
        AgentKind::Shell => Err("shell panes have no conversation".to_string()),
    }
}

/// Read an OpenCode conversation by session id.
///
/// Tries the pane's pinned HTTP server first (`port`, when raum knows it and
/// the TUI is up), then falls back to the `opencode` CLI's export command,
/// which reads the same local store and works for sessions that are no longer
/// running.
///
/// # Errors
/// Returns a human-readable message when neither source produced the session.
pub async fn read_opencode_conversation(
    id: &str,
    port: Option<u16>,
) -> Result<Vec<ConversationMessage>, String> {
    if let Some(port) = port
        && let Some(messages) = fetch_opencode_messages_http("http://127.0.0.1", port, id).await
    {
        return Ok(opencode_messages_to_conversation(&messages));
    }
    let messages = fetch_opencode_messages_cli(id).await?;
    Ok(opencode_messages_to_conversation(&messages))
}

// ---- Claude Code -----------------------------------------------------------

/// Locate `<id>.jsonl` in any `~/.claude/projects/<encoded-cwd>/` directory.
///
/// The encoded-cwd directory is not derivable from a bare session id, so this
/// probes each project directory with one `metadata()` call. Session ids are
/// UUIDs, so the first hit is the session.
pub(super) fn claude_transcript_path_by_id(home_dir: &Path, id: &str) -> Option<PathBuf> {
    let projects = home_dir.join(".claude").join("projects");
    let file_name = format!("{id}.jsonl");
    for entry in std::fs::read_dir(projects).ok()?.flatten() {
        let candidate = entry.path().join(&file_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// The fields of a Claude transcript line the conversation reader looks at.
/// Typed rather than a full [`Value`] so the (often enormous) bookkeeping
/// lines are lexed past instead of materialised.
#[derive(Deserialize)]
struct ClaudeLine {
    #[serde(default)]
    r#type: Option<String>,
    #[serde(default, rename = "isSidechain")]
    is_sidechain: bool,
    #[serde(default, rename = "isMeta")]
    is_meta: bool,
    #[serde(default)]
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    #[serde(default)]
    content: Option<Value>,
}

pub(super) fn parse_claude_conversation(jsonl_path: &Path) -> Vec<ConversationMessage> {
    let Ok(file) = std::fs::File::open(jsonl_path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in std::io::BufReader::new(file).lines() {
        let Ok(line) = line else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<ClaudeLine>(trimmed) else {
            continue;
        };
        // Sidechains are sub-agent conversations; meta entries are context
        // Claude Code injected on the user's behalf.
        if entry.is_sidechain || entry.is_meta {
            continue;
        }
        let Some(content) = entry.message.and_then(|m| m.content) else {
            continue;
        };
        match entry.r#type.as_deref() {
            Some("user") => {
                if let Some(text) = claude::extract_user_prompt_text(&content) {
                    out.push(ConversationMessage::new(ConversationRole::User, text));
                }
            }
            Some("assistant") => push_claude_assistant_blocks(&content, &mut out),
            _ => {}
        }
    }
    out
}

fn push_claude_assistant_blocks(content: &Value, out: &mut Vec<ConversationMessage>) {
    match content {
        Value::String(s) => push_text(out, ConversationRole::Assistant, s),
        Value::Array(blocks) => {
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        if let Some(text) = block.get("text").and_then(Value::as_str) {
                            push_text(out, ConversationRole::Assistant, text);
                        }
                    }
                    Some("tool_use") => {
                        let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let input = block.get("input").unwrap_or(&Value::Null);
                        out.push(ConversationMessage::new(
                            ConversationRole::Tool,
                            tool_line(name, &summarize_tool_input(input)),
                        ));
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

// ---- Codex -----------------------------------------------------------------

#[derive(Deserialize)]
struct CodexLine {
    #[serde(default)]
    r#type: Option<String>,
    #[serde(default)]
    payload: Option<CodexPayload>,
}

#[derive(Deserialize)]
struct CodexPayload {
    #[serde(default)]
    r#type: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    message: Option<Value>,
    #[serde(default)]
    content: Option<Value>,
    #[serde(default)]
    name: Option<String>,
    /// `function_call` input: a JSON document encoded as a string.
    #[serde(default)]
    arguments: Option<Value>,
    /// `custom_tool_call` input: free-form text.
    #[serde(default)]
    input: Option<Value>,
}

/// Which of Codex's two parallel user-turn records an entry came from. See
/// `codex::parse_codex_user_prompts` for why both exist.
#[derive(PartialEq, Eq, Clone, Copy)]
enum CodexUserSource {
    /// `event_msg` / `user_message` — exactly what the user typed.
    Event,
    /// `response_item` / `message` / `role=user` — the API-side record.
    Response,
    NotUser,
}

pub(super) fn parse_codex_conversation(jsonl_path: &Path) -> Vec<ConversationMessage> {
    let Ok(file) = std::fs::File::open(jsonl_path) else {
        return Vec::new();
    };
    let mut items: Vec<(CodexUserSource, ConversationMessage)> = Vec::new();
    for line in std::io::BufReader::new(file).lines() {
        let Ok(line) = line else { break };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<CodexLine>(trimmed) else {
            continue;
        };
        let Some(payload) = entry.payload else {
            continue;
        };
        let payload_type = payload.r#type.as_deref();

        if payload_type == Some("user_message") {
            if let Some(text) = payload.message.as_ref().and_then(Value::as_str) {
                let text = text.trim();
                if !text.is_empty() {
                    items.push((
                        CodexUserSource::Event,
                        ConversationMessage::new(ConversationRole::User, text),
                    ));
                }
            }
            continue;
        }
        if entry.r#type.as_deref() != Some("response_item") {
            continue;
        }
        match payload_type {
            Some("message") => match payload.role.as_deref() {
                Some("user") => {
                    if let Some(text) = payload
                        .content
                        .as_ref()
                        .and_then(codex::extract_codex_content_blocks)
                        .filter(|t| !codex::is_synthetic_codex_user_text(t))
                    {
                        items.push((
                            CodexUserSource::Response,
                            ConversationMessage::new(ConversationRole::User, text),
                        ));
                    }
                }
                Some("assistant") => {
                    if let Some(text) = payload.content.as_ref().and_then(codex_output_text) {
                        items.push((
                            CodexUserSource::NotUser,
                            ConversationMessage::new(ConversationRole::Assistant, text),
                        ));
                    }
                }
                _ => {}
            },
            Some("function_call" | "custom_tool_call" | "local_shell_call") => {
                let name = payload.name.as_deref().unwrap_or("tool");
                let input = payload
                    .arguments
                    .as_ref()
                    .or(payload.input.as_ref())
                    .map_or(Value::Null, decode_embedded_json);
                items.push((
                    CodexUserSource::NotUser,
                    ConversationMessage::new(
                        ConversationRole::Tool,
                        tool_line(name, &summarize_tool_input(&input)),
                    ),
                ));
            }
            _ => {}
        }
    }

    // Prefer the clean typed-prompt records when the rollout has them; the
    // API-side copies would otherwise duplicate every user turn.
    let has_event_prompts = items.iter().any(|(s, _)| *s == CodexUserSource::Event);
    items
        .into_iter()
        .filter(|(source, _)| !(has_event_prompts && *source == CodexUserSource::Response))
        .map(|(_, message)| message)
        .collect()
}

/// Assistant content blocks: `output_text` on current Codex, `text` on older
/// rollouts.
fn codex_output_text(content: &Value) -> Option<String> {
    let combined = match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| {
                matches!(
                    b.get("type").and_then(Value::as_str),
                    Some("output_text" | "text")
                )
            })
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let trimmed = combined.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Codex stores `function_call` arguments as a JSON document inside a string.
/// Decode it when it parses so the summary can pick out the command; keep the
/// raw value otherwise.
fn decode_embedded_json(value: &Value) -> Value {
    match value {
        Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or_else(|_| value.clone()),
        other => other.clone(),
    }
}

// ---- OpenCode --------------------------------------------------------------

/// `GET /session/<id>/message` on the pane's pinned server. `None` on any
/// failure (server down, non-2xx, unexpected body) so the caller falls back.
pub(super) async fn fetch_opencode_messages_http(
    base_url: &str,
    port: u16,
    id: &str,
) -> Option<Vec<Value>> {
    let client = reqwest::Client::builder()
        .timeout(OPENCODE_HTTP_TIMEOUT)
        .build()
        .ok()?;
    let resp = client
        .get(format!("{base_url}:{port}/session/{id}/message"))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Vec<Value>>().await.ok()
}

/// Export a session through the `opencode` CLI. The command moved between
/// releases (`opencode export <id>`, later `opencode session export <id>`),
/// so both spellings are tried.
async fn fetch_opencode_messages_cli(id: &str) -> Result<Vec<Value>, String> {
    let binary = which::which("opencode")
        .map_err(|_| "`opencode` is not on PATH, so the session cannot be exported".to_string())?;
    let mut last_error = String::new();
    for args in [vec!["export", id], vec!["session", "export", id]] {
        let run = tokio::time::timeout(
            OPENCODE_EXPORT_TIMEOUT,
            Command::new(&binary)
                .args(&args)
                .stdin(std::process::Stdio::null())
                // A timed-out export must die with the dropped future, not
                // outlive this process.
                .kill_on_drop(true)
                .output(),
        )
        .await;
        let output = match run {
            Ok(Ok(output)) => output,
            Ok(Err(e)) => {
                last_error = format!("could not run `opencode {}`: {e}", args.join(" "));
                continue;
            }
            Err(_) => {
                last_error = format!("`opencode {}` timed out", args.join(" "));
                continue;
            }
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        if let Some(messages) = messages_from_opencode_export(&stdout) {
            return Ok(messages);
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stdout.trim().is_empty() && stderr.trim().is_empty() {
            // Seen with an npm-installed OpenCode whose platform binary is
            // killed at launch: the launcher exits 0 having printed nothing.
            last_error = format!(
                "`opencode {}` printed nothing — check that the OpenCode CLI itself works \
                 (`opencode --version`)",
                args.join(" ")
            );
            continue;
        }
        last_error = format!(
            "`opencode {}` did not return the session{}",
            args.join(" "),
            stderr
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .map(|l| format!(": {}", l.trim()))
                .unwrap_or_default()
        );
    }
    Err(last_error)
}

/// Pull the message array out of `opencode export` output. The document is
/// `{ "info": …, "messages": [ … ] }`; anything printed before the first `{`
/// (a progress line) is skipped.
pub(super) fn messages_from_opencode_export(stdout: &str) -> Option<Vec<Value>> {
    let start = stdout.find('{')?;
    let doc = serde_json::from_str::<Value>(&stdout[start..]).ok()?;
    doc.get("messages")?.as_array().cloned()
}

/// Normalise OpenCode's `MessageV2.WithParts[]` (`{ info: { role }, parts }`).
pub(super) fn opencode_messages_to_conversation(messages: &[Value]) -> Vec<ConversationMessage> {
    let mut out = Vec::new();
    for message in messages {
        let role = match message.pointer("/info/role").and_then(Value::as_str) {
            Some("user") => ConversationRole::User,
            Some("assistant") => ConversationRole::Assistant,
            _ => continue,
        };
        let Some(parts) = message.get("parts").and_then(Value::as_array) else {
            continue;
        };
        for part in parts {
            match part.get("type").and_then(Value::as_str) {
                Some("text") => {
                    // Synthetic parts are context OpenCode inserted itself.
                    if part.get("synthetic").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    if let Some(text) = part.get("text").and_then(Value::as_str) {
                        push_text(&mut out, role, text);
                    }
                }
                Some("tool") if role == ConversationRole::Assistant => {
                    let name = part.get("tool").and_then(Value::as_str).unwrap_or("tool");
                    let input = part.pointer("/state/input").unwrap_or(&Value::Null);
                    out.push(ConversationMessage::new(
                        ConversationRole::Tool,
                        tool_line(name, &summarize_tool_input(input)),
                    ));
                }
                _ => {}
            }
        }
    }
    out
}

// ---- shared helpers --------------------------------------------------------

fn push_text(out: &mut Vec<ConversationMessage>, role: ConversationRole, text: &str) {
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        out.push(ConversationMessage::new(role, trimmed));
    }
}

fn tool_line(name: &str, summary: &str) -> String {
    if summary.is_empty() {
        name.to_string()
    } else {
        format!("{name}: {summary}")
    }
}

/// Keys that carry the gist of a tool call, most telling first.
const TOOL_SUMMARY_KEYS: &[&str] = &[
    "command",
    "cmd",
    "file_path",
    "filePath",
    "path",
    "pattern",
    "query",
    "url",
    "description",
    "prompt",
];

/// One line describing a tool call's input: the most telling field when the
/// input is an object, the compact JSON otherwise. Whitespace is collapsed and
/// the result is capped at [`MAX_TOOL_SUMMARY_CHARS`].
pub(super) fn summarize_tool_input(input: &Value) -> String {
    let raw = match input {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Object(map) => TOOL_SUMMARY_KEYS
            .iter()
            .find_map(|key| map.get(*key))
            .map_or_else(
                || input.to_string(),
                |v| match v {
                    Value::String(s) => s.clone(),
                    // `command` is an argv array on some Codex tool calls.
                    Value::Array(items) => items
                        .iter()
                        .map(|i| i.as_str().map_or_else(|| i.to_string(), str::to_string))
                        .collect::<Vec<_>>()
                        .join(" "),
                    other => other.to_string(),
                },
            ),
        other => other.to_string(),
    };
    let mut collapsed = String::new();
    for (count, word) in raw.split_whitespace().enumerate() {
        if count > 0 {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
    }
    if collapsed.chars().count() > MAX_TOOL_SUMMARY_CHARS {
        let mut cut: String = collapsed.chars().take(MAX_TOOL_SUMMARY_CHARS).collect();
        cut.push('…');
        cut
    } else {
        collapsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use tempfile::tempdir;

    use ConversationRole::{Assistant, Tool, User};

    fn jsonl(lines: &[Value]) -> String {
        lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn roles_and_text(messages: &[ConversationMessage]) -> Vec<(ConversationRole, &str)> {
        messages.iter().map(|m| (m.role, m.text.as_str())).collect()
    }

    #[test]
    fn claude_conversation_is_found_by_id_in_any_project_dir() {
        let home = tempdir().unwrap();
        let projects = home.path().join(".claude").join("projects");
        fs::create_dir_all(projects.join("-Users-x-other")).unwrap();
        let dir = projects.join("-Users-x-repo--raum-feat");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("sess-1.jsonl"),
            jsonl(&[
                json!({"type": "user", "message": {"content": "fix the flaky test"}}),
                json!({"type": "assistant", "message": {"content": [
                    {"type": "thinking", "thinking": "private reasoning"},
                    {"type": "text", "text": "Looking at it."},
                    {"type": "tool_use", "name": "Bash",
                     "input": {"command": "cargo test\n  --all", "description": "run"}},
                ]}}),
                // Tool results are user-role observations, not prompts.
                json!({"type": "user", "message": {"content": [
                    {"type": "tool_result", "content": "ok"}
                ]}}),
                // Sub-agent sidechain and injected meta entries are dropped.
                json!({"type": "assistant", "isSidechain": true, "message": {"content": [
                    {"type": "text", "text": "sidechain chatter"}
                ]}}),
                json!({"type": "user", "isMeta": true, "message": {"content": "injected context"}}),
                json!({"type": "api-request-blob", "blob": "x".repeat(4096)}),
                json!({"type": "assistant", "message": {"content": [
                    {"type": "text", "text": "Fixed: the test raced on a temp dir."}
                ]}}),
            ]),
        )
        .unwrap();

        let got =
            read_conversation_from_disk(AgentKind::ClaudeCode, "sess-1", home.path()).unwrap();
        assert_eq!(
            roles_and_text(&got),
            vec![
                (User, "fix the flaky test"),
                (Assistant, "Looking at it."),
                (Tool, "Bash: cargo test --all"),
                (Assistant, "Fixed: the test raced on a temp dir."),
            ]
        );
    }

    #[test]
    fn missing_transcripts_are_an_error_not_an_empty_conversation() {
        let home = tempdir().unwrap();
        for kind in [AgentKind::ClaudeCode, AgentKind::Codex] {
            let err = read_conversation_from_disk(kind, "nope", home.path()).unwrap_err();
            assert!(err.contains("nope"), "{err}");
        }
        assert!(read_conversation_from_disk(AgentKind::Shell, "x", home.path()).is_err());
    }

    fn write_codex_rollout(home: &Path, id: &str, lines: &[Value]) {
        let dir = home
            .join(".codex")
            .join("sessions")
            .join("2026")
            .join("12")
            .join("01");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(format!("rollout-2026-12-01T09-26-10-{id}.jsonl")),
            jsonl(lines),
        )
        .unwrap();
    }

    #[test]
    fn codex_conversation_reads_response_items_and_skips_injected_context() {
        let home = tempdir().unwrap();
        write_codex_rollout(
            home.path(),
            "codex-1",
            &[
                json!({"type": "session_meta", "payload": {"id": "codex-1", "cwd": "/repo"}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "developer",
                    "content": [{"type": "input_text", "text": "system rules"}]}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "user",
                    "content": [{"type": "input_text",
                                 "text": "<environment_context>cwd</environment_context>"}]}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "user",
                    "content": [{"type": "input_text", "text": "add a retry"}]}}),
                json!({"type": "response_item", "payload": {"type": "reasoning", "summary": []}}),
                json!({"type": "response_item", "payload": {"type": "function_call",
                    "name": "shell", "arguments": "{\"command\":[\"rg\",\"retry\"]}"}}),
                json!({"type": "response_item",
                    "payload": {"type": "function_call_output", "output": "…"}}),
                json!({"type": "response_item", "payload": {"type": "custom_tool_call",
                    "name": "apply_patch", "input": "*** Begin Patch\n*** Update File: a.rs"}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "assistant",
                    "content": [{"type": "output_text", "text": "Added a retry with backoff."}]}}),
                json!({"type": "event_msg", "payload": {"type": "task_complete",
                    "last_agent_message": "Added a retry with backoff."}}),
            ],
        );

        let got = read_conversation_from_disk(AgentKind::Codex, "codex-1", home.path()).unwrap();
        assert_eq!(
            roles_and_text(&got),
            vec![
                (User, "add a retry"),
                (Tool, "shell: rg retry"),
                (Tool, "apply_patch: *** Begin Patch *** Update File: a.rs"),
                (Assistant, "Added a retry with backoff."),
            ]
        );
    }

    #[test]
    fn codex_typed_prompt_events_replace_the_api_side_copies() {
        // Rollouts that log `user_message` events also log the same turn as a
        // `response_item`; the turn must appear once, in its original position.
        let home = tempdir().unwrap();
        write_codex_rollout(
            home.path(),
            "codex-2",
            &[
                json!({"type": "response_item", "payload": {"type": "message", "role": "user",
                    "content": [{"type": "input_text",
                                 "text": "# AGENTS.md instructions for /repo"}]}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "user",
                    "content": [{"type": "input_text", "text": "first"}]}}),
                json!({"type": "event_msg",
                    "payload": {"type": "user_message", "message": "first"}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "assistant",
                    "content": [{"type": "output_text", "text": "answer"}]}}),
                json!({"type": "event_msg",
                    "payload": {"type": "user_message", "message": "second"}}),
            ],
        );
        let got = read_conversation_from_disk(AgentKind::Codex, "codex-2", home.path()).unwrap();
        assert_eq!(
            roles_and_text(&got),
            vec![(User, "first"), (Assistant, "answer"), (User, "second")]
        );
    }

    fn opencode_messages() -> Vec<Value> {
        vec![
            json!({"info": {"role": "user"}, "parts": [
                {"type": "text", "text": "context blob", "synthetic": true},
                {"type": "text", "text": "rename the module"},
            ]}),
            json!({"info": {"role": "assistant"}, "parts": [
                {"type": "reasoning", "text": "hidden"},
                {"type": "tool", "tool": "edit", "state": {"status": "completed",
                    "input": {"filePath": "src/a.ts", "oldString": "x", "newString": "y"}}},
                {"type": "text", "text": "Renamed."},
            ]}),
        ]
    }

    #[test]
    fn opencode_messages_are_normalised() {
        let got = opencode_messages_to_conversation(&opencode_messages());
        assert_eq!(
            roles_and_text(&got),
            vec![
                (User, "rename the module"),
                (Tool, "edit: src/a.ts"),
                (Assistant, "Renamed."),
            ]
        );
    }

    #[test]
    fn opencode_export_document_is_unwrapped_past_a_progress_line() {
        let doc = json!({"info": {"id": "ses_1"}, "messages": opencode_messages()});
        let stdout = format!("Exporting session: ses_1\n{doc}");
        let messages = messages_from_opencode_export(&stdout).unwrap();
        assert_eq!(messages.len(), 2);
        assert!(messages_from_opencode_export("Error: session not found").is_none());
        assert!(messages_from_opencode_export("{\"info\":{}}").is_none());
    }

    #[tokio::test]
    async fn opencode_conversation_is_fetched_by_session_id_over_http() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/session/ses_1/message"))
            .respond_with(ResponseTemplate::new(200).set_body_json(opencode_messages()))
            .mount(&server)
            .await;
        let uri = server.uri();
        let (base, port) = uri.rsplit_once(':').unwrap();
        let port: u16 = port.parse().unwrap();

        let messages = fetch_opencode_messages_http(base, port, "ses_1")
            .await
            .unwrap();
        assert_eq!(opencode_messages_to_conversation(&messages).len(), 3);
        // A different id is a 404 from the mock: `None`, so the caller falls
        // back to the CLI export instead of reporting an empty conversation.
        assert!(
            fetch_opencode_messages_http(base, port, "ses_other")
                .await
                .is_none()
        );
    }

    #[test]
    fn tool_summaries_are_one_bounded_line() {
        assert_eq!(summarize_tool_input(&Value::Null), "");
        assert_eq!(
            summarize_tool_input(&json!({"pattern": "foo", "path": "src"})),
            "src"
        );
        assert_eq!(summarize_tool_input(&json!({"other": 1})), "{\"other\":1}");
        let long = summarize_tool_input(&json!({"command": "x".repeat(500)}));
        assert_eq!(long.chars().count(), MAX_TOOL_SUMMARY_CHARS + 1);
        assert!(long.ends_with('…'));
    }
}
