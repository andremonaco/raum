//! The *last assistant message* of a session, read from the tail of the
//! harness's own transcript.
//!
//! Doppel uses this as its richest signal: an agent's closing message is where
//! it admits what it skipped, could not verify, or left for later. Only the
//! tail of the file is read — transcripts grow to many megabytes and the
//! closing message is by definition at the end.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

/// How much of the transcript's end is scanned for the closing message.
const TAIL_BYTES: u64 = 512 * 1024;

/// Read up to [`TAIL_BYTES`] from the end of `path` as complete lines (a
/// leading partial line is discarded).
fn tail_lines(path: &Path) -> Vec<String> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map_or(0, |m| m.len());
    let start = len.saturating_sub(TAIL_BYTES);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.lines();
    if start > 0 {
        lines.next();
    }
    lines.map(str::to_string).collect()
}

fn text_blocks(content: &Value, block_types: &[&str]) -> Option<String> {
    let combined = match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| {
                b.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|t| block_types.contains(&t))
            })
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => return None,
    };
    let trimmed = combined.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Claude Code: the last main-thread `type: "assistant"` entry that carries
/// text (tool-use-only entries and subagent sidechains are skipped).
pub(super) fn last_claude_assistant_message(path: &Path) -> Option<String> {
    tail_lines(path).iter().rev().find_map(|line| {
        let entry: Value = serde_json::from_str(line.trim()).ok()?;
        if entry.get("type").and_then(Value::as_str) != Some("assistant")
            || entry.get("isSidechain").and_then(Value::as_bool) == Some(true)
        {
            return None;
        }
        text_blocks(entry.get("message")?.get("content")?, &["text"])
    })
}

/// Codex: the last `agent_message` event, or (older rollouts) the last
/// assistant `response_item` message.
pub(super) fn last_codex_assistant_message(path: &Path) -> Option<String> {
    tail_lines(path).iter().rev().find_map(|line| {
        let entry: Value = serde_json::from_str(line.trim()).ok()?;
        let payload = entry.get("payload")?;
        match payload.get("type").and_then(Value::as_str)? {
            "agent_message" => text_blocks(payload.get("message")?, &[]),
            "message" if payload.get("role").and_then(Value::as_str) == Some("assistant") => {
                text_blocks(payload.get("content")?, &["output_text", "text"])
            }
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(lines: &[&str]) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        f
    }

    #[test]
    fn claude_takes_last_text_and_skips_tool_use_and_sidechains() {
        let f = write(&[
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"early"}]}}"#,
            r#"{"type":"user","message":{"content":"next"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Done. Tests not run."},{"type":"tool_use","name":"Bash"}]}}"#,
            r#"{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"subagent"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read"}]}}"#,
            "not json",
        ]);
        assert_eq!(
            last_claude_assistant_message(f.path()).as_deref(),
            Some("Done. Tests not run.")
        );
    }

    #[test]
    fn codex_supports_both_rollout_shapes() {
        let event = write(&[
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"old shape"}]}}"#,
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Skipped the migration."}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count"}}"#,
        ]);
        assert_eq!(
            last_codex_assistant_message(event.path()).as_deref(),
            Some("Skipped the migration.")
        );
        let legacy = write(&[
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"legacy answer"}]}}"#,
        ]);
        assert_eq!(
            last_codex_assistant_message(legacy.path()).as_deref(),
            Some("legacy answer")
        );
    }

    #[test]
    fn missing_or_empty_transcript_yields_none() {
        assert!(last_claude_assistant_message(Path::new("/nonexistent/x.jsonl")).is_none());
        let empty = write(&[]);
        assert!(last_codex_assistant_message(empty.path()).is_none());
    }

    #[test]
    fn only_the_tail_is_scanned_and_partial_first_line_is_dropped() {
        let filler = format!(
            r#"{{"type":"user","message":{{"content":"{}"}}}}"#,
            "x".repeat(4096)
        );
        let mut lines: Vec<String> = vec![
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"too old"}]}}"#
                .to_string(),
        ];
        lines.extend(std::iter::repeat_n(filler, 200));
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let f = write(&refs);
        assert!(last_claude_assistant_message(f.path()).is_none());
    }
}
