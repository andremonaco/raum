//! Direct readers for each harness's own on-disk transcript.
//!
//! Every supported harness already persists its conversation to disk in some
//! form — Claude Code's `~/.claude/projects/<encoded-cwd>/<session>.jsonl`,
//! Codex's `~/.codex/sessions/...` rollouts, OpenCode's local session store.
//! This module locates those transcripts: the review brief's pointer to the
//! session log ([`discover_transcript_path`]), harness session-id discovery
//! for recovery (by newest file, or by matching a persisted prompt against
//! the user prompts a transcript holds), and the full conversation reader
//! ([`read_conversation_from_disk`]). Anything we can't read (file missing,
//! format changed) degrades to `None` / empty rather than an error.
//!
//! **Per-harness coverage today:**
//!   * Claude Code: newest jsonl in the encoded-cwd dir, filtered for
//!     top-level user messages.
//!   * Codex: walks `~/.codex/sessions/<Y>/<M>/<D>/`, matches each
//!     rollout's `session_meta.cwd` against the supplied cwd, picks the
//!     newest match, and parses `response_item` / `user_message` events.
//!   * OpenCode: session id via `opencode session list` (see
//!     [`discover_opencode_session_id_via_cli`]); conversations via its
//!     export / HTTP API (`conversation.rs`).
//!   * Shell: never has a transcript.
//!
//! [`project_sessions`] is the project-wide counterpart: every recent
//! session of a project across all three harnesses, digested (typed
//! prompts, closing message, shell commands) and redacted.

use std::path::{Path, PathBuf};

use crate::agent::AgentKind;

mod activity;
mod assistant;
mod claude;
mod codex;
mod conversation;
mod opencode;
mod sessions;

#[cfg(test)]
mod tests;

// `clean_claude_user_text` is consumed outside of `review/` (see
// `agent_state.rs`), so the existing path
// `crate::review::transcript::clean_claude_user_text` must keep
// resolving after the split.
pub(crate) use claude::clean_claude_user_text;
pub(crate) use claude::encode_cwd_for_claude;
pub use conversation::{
    ConversationMessage, ConversationRole, read_conversation_from_disk, read_opencode_conversation,
};
pub use opencode::discover_opencode_session_id_via_cli;
pub use sessions::{SessionDigest, SessionLimits, newest_session_ms, project_sessions};

/// Best-effort transcript-file discovery, used by the review brief's
/// "pointer to the full conversation" line. Returns the absolute path of
/// the transcript on disk, or `None` if it can't be located.
#[must_use]
pub fn discover_transcript_path(kind: AgentKind, cwd: &Path, home_dir: &Path) -> Option<PathBuf> {
    match kind {
        AgentKind::ClaudeCode => claude::discover_claude_code_transcript(cwd, home_dir),
        AgentKind::Codex => codex::discover_codex_transcript(cwd, home_dir),
        AgentKind::OpenCode | AgentKind::Shell => None,
    }
}

/// Resolve the Codex session id for the newest rollout launched in
/// `cwd`. This is the same cwd-scoped discovery used for prompt
/// extraction, but returns the resumable id Codex expects in
/// `codex resume <id>`.
///
/// Production use case: older raum builds did not always capture
/// Codex's own session id from hooks, so a recovered pane may have a
/// tracked raum session but no persisted `harness_session_id`. Codex
/// writes the id into the rollout's `session_meta` event and embeds it
/// as the filename suffix; this helper recovers it before falling back
/// to a fresh launch.
#[must_use]
pub fn discover_codex_session_id(cwd: &Path, home_dir: &Path) -> Option<String> {
    let path = codex::discover_codex_transcript(cwd, home_dir)?;
    codex::codex_session_id_from_rollout(&path)
        .or_else(|| codex::codex_session_id_from_filename(&path))
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
}

/// Resolve the Claude Code session id for the newest transcript launched in
/// `cwd`. Claude stores each session as `<session-id>.jsonl`, so the filename
/// stem is the value accepted by `claude --resume <id>`.
#[must_use]
pub fn discover_claude_session_id(cwd: &Path, home_dir: &Path) -> Option<String> {
    let path = claude::discover_claude_code_transcript(cwd, home_dir)?;
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// Resolve a provider session id by matching a persisted raum prompt against
/// transcripts in `cwd`.
///
/// This is narrower than the cwd-newest helpers above: if several raum panes
/// share one worktree, the newest transcript may belong to a sibling pane.
/// Matching the pane's own last prompt gives legacy rows without a captured
/// `harness_session_id` a recoverable path without silently replaying another
/// conversation.
#[must_use]
pub fn discover_session_id_by_prompt(
    kind: AgentKind,
    cwd: &Path,
    home_dir: &Path,
    prompt: &str,
) -> Option<String> {
    let target = prompt.trim();
    if target.is_empty() {
        return None;
    }
    match kind {
        AgentKind::ClaudeCode => {
            claude::discover_claude_session_id_by_prompt(cwd, home_dir, target)
        }
        AgentKind::Codex => codex::discover_codex_session_id_by_prompt(cwd, home_dir, target),
        AgentKind::OpenCode | AgentKind::Shell => None,
    }
}

/// Validate that a captured provider session id belongs to `cwd`.
///
/// Used by reconnect/replay code as a last line of defense against older
/// cwd-newest fallback bugs: if multiple panes share one worktree, a guessed
/// id can point at a sibling session. In that case replay must fail visibly
/// instead of resuming the wrong conversation.
#[must_use]
pub fn harness_session_id_matches_cwd(
    kind: AgentKind,
    cwd: &Path,
    home_dir: &Path,
    harness_session_id: &str,
) -> bool {
    match kind {
        AgentKind::ClaudeCode => {
            claude_transcript_path_for_id(cwd, home_dir, harness_session_id).is_some()
        }
        AgentKind::Codex => {
            codex_transcript_path_for_id(home_dir, harness_session_id).is_some_and(|path| {
                cwd.to_str()
                    .is_some_and(|cwd| codex::codex_rollout_matches_cwd(&path, cwd))
            })
        }
        AgentKind::OpenCode | AgentKind::Shell => true,
    }
}

/// The closing assistant message of the harness session `harness_session_id`,
/// or — when raum never learned that id — of the newest session in `cwd`.
/// A Claude Code session that started in another directory than `cwd` is
/// found by its id all the same.
///
/// Best-effort and file-backed only: OpenCode (HTTP store) and Shell return
/// `None`. Blocking; call from `spawn_blocking`.
pub fn read_last_assistant_message(
    kind: AgentKind,
    cwd: &Path,
    home_dir: &Path,
    harness_session_id: Option<&str>,
) -> Option<String> {
    match kind {
        AgentKind::ClaudeCode => {
            let path = match harness_session_id {
                Some(id) => claude_transcript_path_for_id(cwd, home_dir, id)
                    .or_else(|| conversation::claude_transcript_path_by_id(home_dir, id)),
                None => claude::discover_claude_code_transcript(cwd, home_dir),
            }?;
            assistant::last_claude_assistant_message(&path)
        }
        AgentKind::Codex => {
            let path = match harness_session_id {
                Some(id) => codex_transcript_path_for_id(home_dir, id),
                None => codex::discover_codex_transcript(cwd, home_dir),
            }?;
            assistant::last_codex_assistant_message(&path)
        }
        AgentKind::OpenCode | AgentKind::Shell => None,
    }
}

/// Shell commands run by Claude Code sessions in any of `cwds` (a project
/// root and its worktrees), newest transcripts first, from at most
/// `max_files` transcripts. Blocking.
///
/// Claude Code only; [`project_sessions`] reads every harness.
pub fn project_shell_commands(cwds: &[PathBuf], home_dir: &Path, max_files: usize) -> Vec<String> {
    sessions::claude_session_files(cwds, home_dir, 0)
        .iter()
        .take(max_files)
        .flat_map(|(_, path)| activity::claude_shell_commands(path))
        .collect()
}

/// Shell commands of one Codex rollout. Exposed for callers that already
/// know the rollout path.
pub fn codex_rollout_shell_commands(path: &Path) -> Vec<String> {
    activity::codex_shell_commands(path)
}

/// Direct path lookup for a Claude Code session by its UUID. Returns
/// `Some(path)` only when the corresponding `<id>.jsonl` exists under
/// the worktree's encoded project directory. Cheap — single
/// `metadata()` call, no directory scan.
fn claude_transcript_path_for_id(cwd: &Path, home_dir: &Path, id: &str) -> Option<PathBuf> {
    let encoded = claude::encode_cwd_for_claude(cwd)?;
    let path = home_dir
        .join(".claude")
        .join("projects")
        .join(&encoded)
        .join(format!("{id}.jsonl"));
    path.is_file().then_some(path)
}

fn codex_transcript_path_for_id(home_dir: &Path, id: &str) -> Option<PathBuf> {
    let codex_home = std::env::var_os("CODEX_HOME")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home_dir.join(".codex"), PathBuf::from);
    codex_rollout_path_for_id(&codex_home, id)
}

/// Whether the thread reported by Codex's legacy `notify` program is an
/// interactive CLI session. The same program can be invoked for background
/// threads that inherit the pane's raum id, so verify the exact rollout's
/// source before using its id to identify a pane. Reads only session metadata.
///
/// `None` when no rollout for `id` is visible to raum — Codex may write its
/// sessions under a `CODEX_HOME` set only in the pane's shell — so the
/// caller has to decide without this check.
#[must_use]
pub fn is_interactive_codex_session(home_dir: &Path, id: &str) -> Option<bool> {
    codex_transcript_path_for_id(home_dir, id).map(|path| rollout_is_interactive(&path, id))
}

fn rollout_is_interactive(path: &Path, id: &str) -> bool {
    let Some(meta) = codex::codex_rollout_meta(path) else {
        return false;
    };
    let payload = &meta["payload"];
    meta["type"] == "session_meta" && payload["id"] == id && payload["source"] == "cli"
}

/// Walk Codex's `sessions/<YYYY>/<MM>/<DD>/` tree looking for
/// a rollout whose filename ends with `-<id>.jsonl` (Codex's stable
/// embed of the session id).
///
/// Only filenames are inspected — no rollout is opened or parsed — and the
/// date directories are visited newest-first, so the common case (the id
/// belongs to a session from today or yesterday) returns after reading a
/// couple of directories. A miss still costs a full traversal of the tree,
/// which is unavoidable: the id carries no date.
fn codex_rollout_path_for_id(codex_home: &Path, id: &str) -> Option<PathBuf> {
    let sessions = codex_home.join("sessions");
    if !sessions.is_dir() {
        return None;
    }
    let suffix = format!("-{id}.jsonl");
    for year in codex::subdirs_newest_first(&sessions) {
        for month in codex::subdirs_newest_first(&year) {
            for day in codex::subdirs_newest_first(&month) {
                let Ok(files) = std::fs::read_dir(&day) else {
                    continue;
                };
                for entry in files.flatten() {
                    let p = entry.path();
                    let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if name.ends_with(&suffix) {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

/// Shortest prompt that may be matched by *containment* rather than
/// equality. Substring matching in either direction is how a persisted
/// prompt is reconciled with a transcript that wrapped or truncated it, but
/// on a short prompt it degenerates: `"ok"` is a substring of nearly every
/// transcript, so every session in the worktree would claim the pane. Below
/// this length only an exact match counts.
const MIN_CONTAINMENT_LEN: usize = 12;

/// True when `prompts` contains `target` — exactly, or (for long enough
/// needles) as a substring in either direction.
///
/// Takes a slice: callers build the prompt list only to ask this one
/// question, and the previous by-value signature forced a move plus a drop
/// of every string.
pub(super) fn transcript_contains_prompt(prompts: &[String], target: &str) -> bool {
    let target = target.trim();
    if target.is_empty() {
        return false;
    }
    prompts.iter().any(|prompt| {
        let prompt = prompt.trim();
        if prompt == target {
            return true;
        }
        (target.len() >= MIN_CONTAINMENT_LEN && prompt.contains(target))
            || (prompt.len() >= MIN_CONTAINMENT_LEN && target.contains(prompt))
    })
}
