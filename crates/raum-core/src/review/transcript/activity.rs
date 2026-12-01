//! What a session *did*, read from its transcript: the shell commands it ran.
//!
//! Doppel uses them to learn how a project is operated (where it is deployed,
//! which CLIs talk to it). Streamed line by line with a cheap substring
//! pre-filter — transcripts grow to many megabytes. (What a session *used* is
//! `crate::usage::session_usage`.)

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde_json::Value;

fn lines_containing(path: &Path, needle: &'static str) -> impl Iterator<Item = Value> {
    File::open(path)
        .ok()
        .into_iter()
        .flat_map(|f| BufReader::new(f).lines().map_while(Result::ok))
        .filter(move |line| line.contains(needle))
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
}

/// Claude Code: every `Bash` tool call of the main thread and its subagents.
pub(super) fn claude_shell_commands(path: &Path) -> Vec<String> {
    lines_containing(path, "\"name\":\"Bash\"")
        .flat_map(|entry| {
            entry
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        })
        .filter(|block| {
            block.get("type").and_then(Value::as_str) == Some("tool_use")
                && block.get("name").and_then(Value::as_str) == Some("Bash")
        })
        .filter_map(|block| {
            block
                .get("input")?
                .get("command")?
                .as_str()
                .map(str::to_string)
        })
        .collect()
}

/// Codex: `function_call` items of the shell tools. Arguments are a JSON
/// string holding `command` (argv array or string) or `cmd`.
pub(super) fn codex_shell_commands(path: &Path) -> Vec<String> {
    lines_containing(path, "\"function_call\"")
        .filter_map(|entry| {
            let payload = entry.get("payload")?;
            if payload.get("type")?.as_str()? != "function_call" {
                return None;
            }
            let name = payload.get("name")?.as_str()?;
            if !matches!(
                name,
                "shell" | "exec_command" | "local_shell" | "container.exec"
            ) {
                return None;
            }
            let args: Value = serde_json::from_str(payload.get("arguments")?.as_str()?).ok()?;
            let command = args.get("command").or_else(|| args.get("cmd"))?;
            match command {
                Value::String(s) => Some(s.clone()),
                Value::Array(argv) => {
                    let argv: Vec<&str> = argv.iter().filter_map(Value::as_str).collect();
                    // `["bash", "-lc", "<script>"]` → the script itself.
                    match argv.as_slice() {
                        [shell, flag, script] if shell.ends_with("sh") && flag.starts_with('-') => {
                            Some((*script).to_string())
                        }
                        _ => Some(argv.join(" ")),
                    }
                }
                _ => None,
            }
        })
        .collect()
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
    fn claude_commands_come_from_bash_tool_calls_only() {
        // Shape recorded from a real ~/.claude/projects transcript.
        let f = write(&[
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"deploying"},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"fly deploy -a raum-web","description":"Deploy"},"caller":{"type":"direct"}}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"/x"}}]}}"#,
            r#"{"type":"user","message":{"content":"mentions \"name\":\"Bash\" in text"}}"#,
            r#"{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"tool_use","id":"t3","name":"Bash","input":{"command":"kubectl get pods -n prod"}}]}}"#,
        ]);
        assert_eq!(
            claude_shell_commands(f.path()),
            vec!["fly deploy -a raum-web", "kubectl get pods -n prod"]
        );
    }

    #[test]
    fn codex_commands_accept_argv_string_and_shell_wrapped_forms() {
        let f = write(&[
            r#"{"type":"response_item","payload":{"type":"function_call","name":"shell","arguments":"{\"command\":[\"bash\",\"-lc\",\"vercel ls\"]}"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"gh run list\"}"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"shell","arguments":"{\"command\":[\"git\",\"status\"]}"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"send_message","arguments":"{\"target\":\"/root\"}"}}"#,
        ]);
        assert_eq!(
            codex_shell_commands(f.path()),
            vec!["vercel ls", "gh run list", "git status"]
        );
    }
}
