//! Every recent session of one project, across harnesses, boiled down to
//! what a reader needs to know what was worked on: the prompts people typed,
//! how each session ended, and the shell commands it ran.
//!
//! doppel's hydration reads this to get to know a project. Where each
//! harness keeps its sessions:
//!
//! * **Claude Code** — `~/.claude/projects/<encoded-cwd>/*.jsonl`, so a
//!   project's sessions are one directory listing per cwd.
//! * **Codex** — `~/.codex/sessions/<Y>/<M>/<D>/rollout-*.jsonl`, grouped by
//!   date, not by project. Only each rollout's first line says where it ran,
//!   so rollouts are opened newest first up to a budget
//!   ([`SessionLimits::max_codex_scanned`]); older sessions may be missed.
//! * **OpenCode** — no file per session. Its own store,
//!   `~/.local/share/opencode/opencode.db` (SQLite, OpenCode 1.x), is read
//!   strictly read-only, as the usage readout already does. No `opencode`
//!   process is started; without the database there is simply nothing.
//!
//! Blocking and bounded: a number of sessions per harness, of prompts per
//! session, and characters per text. Every text is redacted
//! ([`crate::doppel::secrets::redact_text`]) **before** it is clipped, so a
//! cut can never leave half of a credential readable.

use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use tracing::debug;

use super::{activity, assistant, claude, codex};
use crate::agent::AgentKind;
use crate::doppel::secrets::redact_text;
use crate::usage::time::system_time_ms;

/// How much of a project's history [`project_sessions`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionLimits {
    /// Newest sessions read per harness.
    pub max_sessions: usize,
    /// Codex rollouts whose first line is opened looking for this
    /// project's, newest first (rollouts are grouped by date, not project).
    pub max_codex_scanned: usize,
    /// Only sessions touched after this instant (unix ms); 0 = any age.
    pub since_ms: u64,
    /// Prompts kept per session: the first (the task) and the newest.
    pub max_prompts: usize,
    pub max_prompt_chars: usize,
    /// The end of the closing message is kept: conclusions and caveats
    /// close a message.
    pub max_closing_chars: usize,
    /// Shell commands kept per session, in the order they ran.
    pub max_commands: usize,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            max_sessions: 40,
            // Opening a rollout reads one line, and the scan stops once
            // `max_sessions` are found: a quiet project's sessions are
            // still found behind thousands of a busy one's.
            max_codex_scanned: 5_000,
            since_ms: 0,
            max_prompts: 6,
            max_prompt_chars: 600,
            max_closing_chars: 800,
            max_commands: 200,
        }
    }
}

/// One session, as much as a reader needs. Every text is redacted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionDigest {
    pub harness: AgentKind,
    /// When the session was last written to (unix ms).
    pub at_ms: u64,
    /// What people typed, oldest first.
    pub prompts: Vec<String>,
    /// The end of the session's closing assistant message.
    pub closing: Option<String>,
    /// Shell commands it ran, oldest first.
    pub commands: Vec<String>,
}

/// Longest shell command kept. Long ones are heredocs writing files; what
/// follows the program and its first arguments says nothing about how the
/// project is run.
const MAX_COMMAND_CHARS: usize = 400;
/// Parts read from one OpenCode session (text and shell calls only).
const MAX_OPENCODE_PARTS: usize = 4000;

/// The recent sessions of a project — every harness, in any of `cwds` (its
/// root and worktrees) — newest first. Blocking; best effort: a harness
/// whose history cannot be read contributes nothing.
pub fn project_sessions(
    cwds: &[PathBuf],
    home_dir: &Path,
    limits: SessionLimits,
) -> Vec<SessionDigest> {
    let mut out = claude_sessions(cwds, home_dir, limits);
    out.extend(codex_sessions(cwds, home_dir, limits));
    out.extend(opencode_sessions(cwds, home_dir, limits));
    out.sort_by_key(|s| Reverse(s.at_ms));
    out
}

/// Claude Code transcripts of `cwds` touched after `since_ms`, newest first.
pub(super) fn claude_session_files(
    cwds: &[PathBuf],
    home_dir: &Path,
    since_ms: u64,
) -> Vec<(u64, PathBuf)> {
    let mut files: Vec<(u64, PathBuf)> = cwds
        .iter()
        .filter_map(|cwd| claude::encode_cwd_for_claude(cwd))
        .map(|encoded| home_dir.join(".claude").join("projects").join(encoded))
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("jsonl"))
        .filter_map(|e| {
            let at = system_time_ms(e.metadata().ok()?.modified().ok()?);
            Some((u64::try_from(at).ok()?, e.path()))
        })
        .filter(|(at, _)| *at > since_ms)
        .collect();
    files.sort_by_key(|f| Reverse(f.0));
    files
}

/// When the newest Claude Code transcript of `cwds` was last written (unix
/// ms), from file times only: no transcript is opened, so nothing anyone
/// wrote in one is read. 0 when there is none. A cwd without a transcript
/// directory has none; any other failure to list one is an error, so the
/// caller can tell "none" from "could not look".
///
/// # Errors
/// A transcript directory exists but cannot be listed.
pub fn newest_session_ms(cwds: &[PathBuf], home_dir: &Path) -> std::io::Result<u64> {
    let mut newest = 0;
    for encoded in cwds
        .iter()
        .filter_map(|cwd| claude::encode_cwd_for_claude(cwd))
    {
        let dir = home_dir.join(".claude").join("projects").join(encoded);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(at) = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| u64::try_from(system_time_ms(t)).ok())
            else {
                continue;
            };
            newest = newest.max(at);
        }
    }
    Ok(newest)
}

fn claude_sessions(cwds: &[PathBuf], home_dir: &Path, limits: SessionLimits) -> Vec<SessionDigest> {
    claude_session_files(cwds, home_dir, limits.since_ms)
        .into_iter()
        .take(limits.max_sessions)
        .filter_map(|(at_ms, path)| {
            digest(
                AgentKind::ClaudeCode,
                at_ms,
                claude::parse_claude_typed_prompts(&path),
                assistant::last_claude_assistant_message(&path),
                activity::claude_shell_commands(&path),
                limits,
            )
        })
        .collect()
}

/// Codex rollouts launched in any of `cwds` and touched after `since_ms`,
/// newest first. At most `max_scanned` rollouts are opened (first line
/// only) and at most `max_found` returned.
pub(super) fn codex_rollouts_for(
    cwds: &[PathBuf],
    home_dir: &Path,
    since_ms: u64,
    max_scanned: usize,
    max_found: usize,
) -> Vec<(u64, PathBuf)> {
    let wanted: Vec<&str> = cwds.iter().filter_map(|c| c.to_str()).collect();
    codex::rollouts_newest_first(home_dir)
        .into_iter()
        .filter_map(|(modified, path)| Some((u64::try_from(system_time_ms(modified)).ok()?, path)))
        .take_while(|(at, _)| *at > since_ms)
        .take(max_scanned)
        .filter(|(_, path)| {
            let Some(meta) = codex::codex_rollout_meta(path) else {
                return false;
            };
            let cwd = meta
                .pointer("/payload/cwd")
                .or_else(|| meta.pointer("/cwd"))
                .and_then(Value::as_str);
            // A sub-agent's rollout (a spawned helper, an approval
            // reviewer) is part of the session that started it.
            let subagent = meta
                .pointer("/payload/source")
                .is_some_and(|source| source.get("subagent").is_some());
            !subagent && cwd.is_some_and(|cwd| wanted.contains(&cwd))
        })
        .take(max_found)
        .collect()
}

fn codex_sessions(cwds: &[PathBuf], home_dir: &Path, limits: SessionLimits) -> Vec<SessionDigest> {
    codex_rollouts_for(
        cwds,
        home_dir,
        limits.since_ms,
        limits.max_codex_scanned,
        limits.max_sessions,
    )
    .into_iter()
    .filter_map(|(at_ms, path)| {
        digest(
            AgentKind::Codex,
            at_ms,
            codex::parse_codex_user_prompts(&path),
            assistant::last_codex_assistant_message(&path),
            activity::codex_shell_commands(&path),
            limits,
        )
    })
    .collect()
}

/// OpenCode's store, under `home_dir`.
fn opencode_db(home_dir: &Path) -> PathBuf {
    home_dir
        .join(".local")
        .join("share")
        .join("opencode")
        .join("opencode.db")
}

fn opencode_sessions(
    cwds: &[PathBuf],
    home_dir: &Path,
    limits: SessionLimits,
) -> Vec<SessionDigest> {
    let db = opencode_db(home_dir);
    if !db.is_file() || cwds.is_empty() {
        return Vec::new();
    }
    match read_opencode_sessions(&db, cwds, limits) {
        Ok(sessions) => sessions,
        Err(e) => {
            // A locked database or another schema: no OpenCode sessions.
            debug!(path = %db.display(), error = %e, "opencode sessions: database read failed");
            Vec::new()
        }
    }
}

fn read_opencode_sessions(
    db: &Path,
    cwds: &[PathBuf],
    limits: SessionLimits,
) -> rusqlite::Result<Vec<SessionDigest>> {
    use rusqlite::{Connection, OpenFlags, params_from_iter};
    let conn = Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(250))?;

    // Top-level sessions only: a sub-agent's session is part of its parent.
    let dirs: Vec<String> = cwds
        .iter()
        .filter_map(|c| c.to_str().map(str::to_string))
        .collect();
    let placeholders = vec!["?"; dirs.len()].join(", ");
    let sql = format!(
        "SELECT id, time_updated FROM session \
         WHERE parent_id IS NULL AND directory IN ({placeholders}) \
         ORDER BY time_updated DESC LIMIT {}",
        limits.max_sessions
    );
    let mut stmt = conn.prepare(&sql)?;
    let sessions: Vec<(String, i64)> = stmt
        .query_map(params_from_iter(dirs.iter()), |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;

    // `instr` keeps tool output and reasoning (the bulk of a session) out of
    // the JSON parser: only text parts and shell calls are read.
    let mut parts = conn.prepare(&format!(
        "SELECT p.message_id, m.data, p.data FROM part p JOIN message m ON m.id = p.message_id \
         WHERE p.session_id = ?1 \
           AND (instr(p.data, '\"type\":\"text\"') > 0 OR instr(p.data, '\"tool\":\"bash\"') > 0) \
         ORDER BY p.time_created, p.id LIMIT {MAX_OPENCODE_PARTS}"
    ))?;
    let mut out = Vec::new();
    for (id, updated) in sessions {
        let Ok(at_ms) = u64::try_from(updated) else {
            continue;
        };
        if at_ms <= limits.since_ms {
            continue;
        }
        let rows: Vec<(String, String, String)> = parts
            .query_map([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let (prompts, closing, commands) = opencode_session_parts(&rows);
        out.extend(digest(
            AgentKind::OpenCode,
            at_ms,
            prompts,
            closing,
            commands,
            limits,
        ));
    }
    Ok(out)
}

/// Prompts (one per user message), the closing message (the text of the
/// last assistant message) and the shell commands of one OpenCode session,
/// from its `(message id, message JSON, part JSON)` rows in order.
fn opencode_session_parts(
    rows: &[(String, String, String)],
) -> (Vec<String>, Option<String>, Vec<String>) {
    let mut prompts: Vec<(String, String)> = Vec::new();
    let mut closing: Option<(String, String)> = None;
    let mut commands = Vec::new();
    for (message_id, message, part) in rows {
        let (Ok(message), Ok(part)) = (
            serde_json::from_str::<Value>(message),
            serde_json::from_str::<Value>(part),
        ) else {
            continue;
        };
        let role = message.get("role").and_then(Value::as_str);
        match part.get("type").and_then(Value::as_str) {
            Some("text") => {
                // Synthetic or ignored parts are context OpenCode added.
                let skip = ["synthetic", "ignored"]
                    .iter()
                    .any(|k| part.get(*k).and_then(Value::as_bool) == Some(true));
                let Some(text) = part.get("text").and_then(Value::as_str) else {
                    continue;
                };
                if skip || text.trim().is_empty() {
                    continue;
                }
                let target = match role {
                    Some("user") => {
                        if prompts.last().is_none_or(|(id, _)| id != message_id) {
                            prompts.push((message_id.clone(), String::new()));
                        }
                        prompts.last_mut()
                    }
                    Some("assistant") => {
                        if closing.as_ref().is_none_or(|(id, _)| id != message_id) {
                            closing = Some((message_id.clone(), String::new()));
                        }
                        closing.as_mut()
                    }
                    _ => None,
                };
                if let Some((_, combined)) = target {
                    if !combined.is_empty() {
                        combined.push('\n');
                    }
                    combined.push_str(text.trim());
                }
            }
            Some("tool") if part.get("tool").and_then(Value::as_str) == Some("bash") => {
                if let Some(command) = part.pointer("/state/input/command").and_then(Value::as_str)
                {
                    commands.push(command.to_string());
                }
            }
            _ => {}
        }
    }
    (
        prompts.into_iter().map(|(_, text)| text).collect(),
        closing.map(|(_, text)| text),
        commands,
    )
}

/// Redact, then cap. `None` for a session with nothing in it.
fn digest(
    harness: AgentKind,
    at_ms: u64,
    prompts: Vec<String>,
    closing: Option<String>,
    commands: Vec<String>,
    limits: SessionLimits,
) -> Option<SessionDigest> {
    let mut prompts: Vec<String> = prompts
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| clip_head(&redact_text(p), limits.max_prompt_chars))
        .collect();
    if prompts.len() > limits.max_prompts {
        // The first prompt is the task; the newest say where it ended up.
        let keep_tail = limits.max_prompts.saturating_sub(1);
        let tail = prompts.split_off(prompts.len() - keep_tail);
        prompts.truncate(usize::from(limits.max_prompts > 0));
        prompts.extend(tail);
    }
    let closing = closing
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|c| clip_tail(&redact_text(c), limits.max_closing_chars))
        .filter(|c| !c.is_empty());
    let commands: Vec<String> = commands
        .iter()
        .map(|c| c.trim())
        .filter(|c| !c.is_empty())
        .take(limits.max_commands)
        .map(|c| clip_head(&redact_text(c), MAX_COMMAND_CHARS))
        .collect();
    if prompts.is_empty() && closing.is_none() && commands.is_empty() {
        return None;
    }
    Some(SessionDigest {
        harness,
        at_ms,
        prompts,
        closing,
        commands,
    })
}

/// The first `max` characters, marked when cut.
fn clip_head(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str(" […]");
    out
}

/// The last `max` characters, marked when cut.
fn clip_tail(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    let tail: String = s.chars().skip(count - max).collect();
    format!("[…] {tail}")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn set_mtime(path: &Path, ms: u64) {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + Duration::from_millis(ms))
            .unwrap();
    }

    fn claude_dir(home: &Path, cwd: &str) -> PathBuf {
        let dir = home
            .join(".claude")
            .join("projects")
            .join(claude::encode_cwd_for_claude(Path::new(cwd)).unwrap());
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn lines(lines: &[&str]) -> String {
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }

    const DAY: u64 = 86_400_000;
    const T0: u64 = 1_780_000_000_000;

    /// Shapes recorded from real `~/.claude/projects` transcripts.
    #[test]
    fn claude_sessions_of_the_root_and_its_worktrees_newest_first() {
        let home = tempfile::tempdir().unwrap();
        let root = claude_dir(home.path(), "/work/shop");
        let worktree = claude_dir(home.path(), "/work/shop/.raum/feat");
        let elsewhere = claude_dir(home.path(), "/work/other");

        let old = root.join("old.jsonl");
        fs::write(
            &old,
            lines(&[
                r#"{"type":"user","origin":{"kind":"human"},"message":{"content":"add a checkout page"}}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Added it. I did not run the e2e tests."}]}}"#,
            ]),
        )
        .unwrap();
        set_mtime(&old, T0);

        let new = worktree.join("new.jsonl");
        fs::write(
            &new,
            lines(&[
                // Injected by Claude Code, not typed: all skipped.
                r#"{"type":"user","isMeta":true,"message":{"content":"Base directory for this skill: …"}}"#,
                r#"{"type":"user","isCompactSummary":true,"isVisibleInTranscriptOnly":true,"message":{"content":"This session is being continued…"}}"#,
                r#"{"type":"user","origin":{"kind":"task-notification"},"message":{"content":"<task-notification>done</task-notification>"}}"#,
                r#"{"type":"user","isSidechain":true,"message":{"content":"sub-agent brief"}}"#,
                r#"{"type":"user","message":{"content":"[Request interrupted by user]"}}"#,
                r#"{"type":"user","message":{"content":"Another Claude session sent a message:\n<teammate-message teammate_id=\"x\">hi</teammate-message>"}}"#,
                // Typed.
                r#"{"type":"user","origin":{"kind":"human"},"message":{"content":[{"type":"text","text":"fix the flaky cart test<system-reminder>ignore</system-reminder>"}]}}"#,
                r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"fly deploy -a shop-web"}}]}}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Fixed; deployed."}]}}"#,
            ]),
        )
        .unwrap();
        set_mtime(&new, T0 + DAY);

        let foreign = elsewhere.join("x.jsonl");
        fs::write(
            &foreign,
            lines(&[r#"{"type":"user","message":{"content":"not this project"}}"#]),
        )
        .unwrap();

        let cwds = [
            PathBuf::from("/work/shop"),
            PathBuf::from("/work/shop/.raum/feat"),
        ];
        let sessions = project_sessions(&cwds, home.path(), SessionLimits::default());
        assert_eq!(sessions.len(), 2);
        let (newest, oldest) = (&sessions[0], &sessions[1]);
        assert_eq!(newest.harness, AgentKind::ClaudeCode);
        assert_eq!(newest.at_ms, T0 + DAY);
        assert_eq!(newest.prompts, ["fix the flaky cart test"]);
        assert_eq!(newest.closing.as_deref(), Some("Fixed; deployed."));
        assert_eq!(newest.commands, ["fly deploy -a shop-web"]);
        assert_eq!(oldest.prompts, ["add a checkout page"]);
        assert_eq!(
            oldest.closing.as_deref(),
            Some("Added it. I did not run the e2e tests.")
        );

        // Only what is newer than a previous read.
        let since = SessionLimits {
            since_ms: T0,
            ..SessionLimits::default()
        };
        let newer = project_sessions(&cwds, home.path(), since);
        assert_eq!(newer.len(), 1);
        assert_eq!(newer[0].at_ms, T0 + DAY);

        // The same listing still feeds the shell commands of a project.
        assert_eq!(
            crate::review::transcript::project_shell_commands(&cwds, home.path(), 10),
            ["fly deploy -a shop-web"]
        );
    }

    #[test]
    fn prompts_keep_the_task_and_the_newest_and_texts_are_capped() {
        let home = tempfile::tempdir().unwrap();
        let dir = claude_dir(home.path(), "/work/shop");
        let mut entries: Vec<String> = (1..=10)
            .map(|n| format!(r#"{{"type":"user","message":{{"content":"prompt {n}"}}}}"#))
            .collect();
        entries.push(format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{}THE END"}}]}}}}"#,
            "x".repeat(2000)
        ));
        let refs: Vec<&str> = entries.iter().map(String::as_str).collect();
        fs::write(dir.join("s.jsonl"), lines(&refs)).unwrap();

        let limits = SessionLimits {
            max_prompts: 3,
            max_closing_chars: 20,
            ..SessionLimits::default()
        };
        let sessions = project_sessions(&[PathBuf::from("/work/shop")], home.path(), limits);
        assert_eq!(sessions[0].prompts, ["prompt 1", "prompt 9", "prompt 10"]);
        let closing = sessions[0].closing.as_deref().unwrap();
        assert!(closing.starts_with("[…] ") && closing.ends_with("THE END"));
        assert!(closing.chars().count() <= 20 + 4);
    }

    #[test]
    fn a_quiet_projects_codex_sessions_are_found_behind_a_busy_one() {
        let home = tempfile::tempdir().unwrap();
        let body =
            [r#"{"type":"event_msg","payload":{"type":"user_message","message":"tidy the docs"}}"#];
        for i in 0..3 {
            rollout(
                home.path(),
                "01",
                &format!("quiet{i}"),
                "/work/quiet",
                &body,
                T0 + i,
            );
        }
        for i in 0..500 {
            let name = format!("busy{i}");
            rollout(home.path(), "02", &name, "/work/busy", &body, T0 + DAY + i);
        }
        let cwds = [PathBuf::from("/work/quiet")];
        let sessions = project_sessions(&cwds, home.path(), SessionLimits::default());
        let mut found: Vec<u64> = sessions.iter().map(|s| s.at_ms).collect();
        found.sort_unstable();
        assert_eq!(found, [T0, T0 + 1, T0 + 2]);
        assert!(sessions.iter().all(|s| s.prompts == ["tidy the docs"]));
    }

    fn rollout(home: &Path, day: &str, name: &str, cwd: &str, body: &[&str], mtime: u64) {
        let dir = home
            .join(".codex")
            .join("sessions")
            .join("2026")
            .join("11")
            .join(day);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("rollout-{name}.jsonl"));
        let meta =
            format!(r#"{{"type":"session_meta","payload":{{"id":"{name}","cwd":"{cwd}"}}}}"#);
        let mut all = vec![meta.as_str()];
        all.extend_from_slice(body);
        fs::write(&path, lines(&all)).unwrap();
        set_mtime(&path, mtime);
    }

    /// Shapes recorded from real `~/.codex/sessions` rollouts.
    #[test]
    fn codex_rollouts_are_matched_by_cwd_within_a_scan_budget() {
        let home = tempfile::tempdir().unwrap();
        let body = [
            r##"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions for /work/shop"}]}}"##,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"migrate the orders table"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"kubectl get pods -n shop\"}"}}"#,
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Migrated. Backfill still to do."}}"#,
        ];
        rollout(home.path(), "01", "a", "/work/shop", &body, T0);
        rollout(home.path(), "02", "b", "/work/other", &body, T0 + DAY);
        rollout(
            home.path(),
            "03",
            "c",
            "/work/shop/.raum/feat",
            &body,
            T0 + 2 * DAY,
        );
        // An approval reviewer Codex spawned: part of its parent, not a session.
        let dir = home.path().join(".codex/sessions/2026/11/03");
        let guardian = dir.join("rollout-guardian.jsonl");
        fs::write(
            &guardian,
            lines(&[
                r#"{"type":"session_meta","payload":{"id":"g","cwd":"/work/shop","source":{"subagent":{"other":"guardian"}}}}"#,
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"assess this approval request"}}"#,
            ]),
        )
        .unwrap();
        set_mtime(&guardian, T0 + 3 * DAY);

        let cwds = [
            PathBuf::from("/work/shop"),
            PathBuf::from("/work/shop/.raum/feat"),
        ];
        let sessions = project_sessions(&cwds, home.path(), SessionLimits::default());
        assert_eq!(sessions.len(), 2);
        assert!(sessions.iter().all(|s| s.harness == AgentKind::Codex));
        assert_eq!(sessions[0].at_ms, T0 + 2 * DAY);
        assert_eq!(sessions[1].at_ms, T0);
        assert_eq!(sessions[0].prompts, ["migrate the orders table"]);
        assert_eq!(
            sessions[0].closing.as_deref(),
            Some("Migrated. Backfill still to do.")
        );
        assert_eq!(sessions[0].commands, ["kubectl get pods -n shop"]);

        // The budget counts rollouts opened, matching or not: the three
        // newest are opened, the oldest (this project's) is never looked at.
        let found = codex_rollouts_for(&cwds, home.path(), 0, 3, 10);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, T0 + 2 * DAY);
        // Older than the last read: not opened at all.
        assert_eq!(
            codex_rollouts_for(&cwds, home.path(), T0 + DAY, 10, 10).len(),
            1
        );
    }

    fn opencode_store(home: &Path) -> rusqlite::Connection {
        let dir = home.join(".local").join("share").join("opencode");
        fs::create_dir_all(&dir).unwrap();
        let conn = rusqlite::Connection::open(dir.join("opencode.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT NOT NULL,
                time_updated INTEGER NOT NULL);
             CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, data TEXT NOT NULL);
             CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT NOT NULL,
                session_id TEXT NOT NULL, time_created INTEGER NOT NULL, data TEXT NOT NULL);",
        )
        .unwrap();
        conn
    }

    /// Layout as in a real `opencode.db` (OpenCode 1.x).
    #[test]
    fn opencode_sessions_are_read_from_its_store() {
        let home = tempfile::tempdir().unwrap();
        let conn = opencode_store(home.path());
        let t = i64::try_from(T0).unwrap();
        for (id, parent, dir) in [
            ("s1", None, "/work/shop"),
            ("s2", Some("s1"), "/work/shop"),
            ("s3", None, "/work/other"),
        ] {
            conn.execute(
                "INSERT INTO session VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![id, parent, dir, t],
            )
            .unwrap();
        }
        let rows = [
            (
                "m1",
                "s1",
                r#"{"role":"user"}"#,
                "p1",
                r#"{"type":"text","text":"cache the catalog"}"#,
            ),
            (
                "m1",
                "s1",
                r#"{"role":"user"}"#,
                "p2",
                r#"{"type":"text","text":"context","synthetic":true}"#,
            ),
            (
                "m2",
                "s1",
                r#"{"role":"assistant"}"#,
                "p3",
                r#"{"type":"tool","tool":"bash","state":{"input":{"command":"vercel ls"}}}"#,
            ),
            (
                "m2",
                "s1",
                r#"{"role":"assistant"}"#,
                "p4",
                r#"{"type":"reasoning","text":"hmm"}"#,
            ),
            (
                "m2",
                "s1",
                r#"{"role":"assistant"}"#,
                "p5",
                r#"{"type":"text","text":"Cached for 5 minutes."}"#,
            ),
            (
                "m3",
                "s2",
                r#"{"role":"user"}"#,
                "p6",
                r#"{"type":"text","text":"sub-agent"}"#,
            ),
            (
                "m4",
                "s3",
                r#"{"role":"user"}"#,
                "p7",
                r#"{"type":"text","text":"other project"}"#,
            ),
        ];
        for (n, (message, session, mdata, part, pdata)) in rows.iter().enumerate() {
            conn.execute(
                "INSERT OR IGNORE INTO message VALUES (?1, ?2, ?3)",
                [message, session, mdata],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO part VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![part, message, session, i64::try_from(n).unwrap(), pdata],
            )
            .unwrap();
        }
        drop(conn);

        let sessions = project_sessions(
            &[PathBuf::from("/work/shop")],
            home.path(),
            SessionLimits::default(),
        );
        assert_eq!(sessions.len(), 1, "{sessions:?}");
        let s = &sessions[0];
        assert_eq!((s.harness, s.at_ms), (AgentKind::OpenCode, T0));
        assert_eq!(s.prompts, ["cache the catalog"]);
        assert_eq!(s.closing.as_deref(), Some("Cached for 5 minutes."));
        assert_eq!(s.commands, ["vercel ls"]);

        // Nothing newer than the last read.
        let since = SessionLimits {
            since_ms: T0,
            ..SessionLimits::default()
        };
        assert!(project_sessions(&[PathBuf::from("/work/shop")], home.path(), since).is_empty());
    }

    #[test]
    fn newest_session_ms_reads_file_times_of_the_given_cwds_only() {
        let home = tempfile::tempdir().unwrap();
        let root = claude_dir(home.path(), "/work/shop");
        let worktree = claude_dir(home.path(), "/work/shop/.raum/feat");
        let elsewhere = claude_dir(home.path(), "/work/other");
        // Not even valid JSON: only the file's time is read.
        for (dir, name, at) in [
            (&root, "a.jsonl", T0),
            (&worktree, "b.jsonl", T0 + DAY),
            (&elsewhere, "c.jsonl", T0 + 5 * DAY),
            (&root, "notes.txt", T0 + 9 * DAY),
        ] {
            let path = dir.join(name);
            fs::write(&path, "not json").unwrap();
            set_mtime(&path, at);
        }
        let cwds = [
            PathBuf::from("/work/shop"),
            PathBuf::from("/work/shop/.raum/feat"),
        ];
        assert_eq!(newest_session_ms(&cwds, home.path()).unwrap(), T0 + DAY);
        assert_eq!(newest_session_ms(&cwds[..1], home.path()).unwrap(), T0);
        // No transcripts at all is none, not an error.
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(newest_session_ms(&cwds, empty.path()).unwrap(), 0);
        // A transcript directory that cannot be listed is an error.
        let blocked = tempfile::tempdir().unwrap();
        let dir = claude_dir(blocked.path(), "/work/shop");
        fs::remove_dir(&dir).unwrap();
        fs::write(&dir, "a file where the directory should be").unwrap();
        assert!(newest_session_ms(&cwds, blocked.path()).is_err());
    }

    #[test]
    fn no_history_anywhere_is_no_sessions() {
        let home = tempfile::tempdir().unwrap();
        // A database of another shape is no history either.
        let dir = home.path().join(".local").join("share").join("opencode");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("opencode.db"), "not a database").unwrap();
        assert!(
            project_sessions(
                &[PathBuf::from("/work/shop")],
                home.path(),
                SessionLimits::default()
            )
            .is_empty()
        );
    }

    #[test]
    fn a_token_in_a_session_is_redacted_before_it_is_cut() {
        let home = tempfile::tempdir().unwrap();
        let dir = claude_dir(home.path(), "/work/shop");
        let token = "sk-ant-api03-Zx9Qw8Er7Ty6Ui5Op4As3Df2Gh1Jk0LmNbVcXz";
        let prompt = format!("deploy with ANTHROPIC_API_KEY={token} please");
        let entries = [
            format!(r#"{{"type":"user","message":{{"content":"{prompt}"}}}}"#),
            format!(
                r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"Bash","input":{{"command":"curl -H 'Authorization: Bearer {token}' https://api.shop.example"}}}}]}}}}"#
            ),
            format!(
                r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Used {token} to deploy."}}]}}}}"#
            ),
        ];
        let refs: Vec<&str> = entries.iter().map(String::as_str).collect();
        fs::write(dir.join("s.jsonl"), lines(&refs)).unwrap();
        // The cut falls inside the key: cut first, its head would survive.
        let limits = SessionLimits {
            max_prompt_chars: 45,
            ..SessionLimits::default()
        };
        let s = &project_sessions(&[PathBuf::from("/work/shop")], home.path(), limits)[0];
        let all = format!("{:?}", (&s.prompts, &s.closing, &s.commands));
        assert!(!all.contains("Zx9Qw8"), "{all}");
        assert!(!all.contains("sk-ant"), "{all}");
        assert!(s.prompts[0].starts_with("deploy with ANTHROPIC_API_KEY=[redacted]"));
    }
}
