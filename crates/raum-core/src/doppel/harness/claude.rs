//! Claude Code: `claude -p`, prompt on stdin, streamed JSON events.

use serde_json::Value;

use super::{
    Capabilities, HeadlessHarness, ModelTier, ReadOnly, RunRequest, extract_ops, first_line,
    has_flag, json_lines,
};
use crate::agent::AgentKind;
use crate::doppel::headless::{HeadlessSpec, RunUsage};
use crate::doppel::model::DoppelOps;
use crate::harness::ModelOverride;
use crate::harness::launch::shell_single_quote;

#[derive(Debug, Clone, Copy)]
pub struct ClaudeCode;

impl HeadlessHarness for ClaudeCode {
    fn kind(&self) -> AgentKind {
        AgentKind::ClaudeCode
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            structured_output: true,
            web_search: true,
            web_fetch: true,
            read_only: ReadOnly::ToolAllowList,
            reads_repo: true,
            ephemeral: true,
            reports_plan_use: true,
            reports_cost: true,
        }
    }

    /// A full model id rather than an alias: an alias such as `haiku` is
    /// resolved by the installed CLI and has been observed to land on a
    /// larger model.
    fn default_model(&self, tier: ModelTier) -> Option<ModelOverride> {
        match tier {
            ModelTier::Cheap => Some(ModelOverride {
                model: "claude-haiku-5-5".to_string(),
                effort: None,
            }),
            ModelTier::Strong => None,
        }
    }

    /// Read-only: plan mode, and only reading tools exist in the run
    /// (`--tools`); `--strict-mcp-config` without a config leaves out every
    /// MCP server, whose tools `--tools` does not cover.
    fn spec(&self, run: &RunRequest<'_>) -> HeadlessSpec {
        let schema = run.schema();
        let online = run.online();
        let mut args: Vec<String> = [
            "-p",
            // Streamed events rather than one envelope: the stream also
            // carries `rate_limit_event`, the real utilization of the user's
            // plan windows, which Doppel paces itself by.
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--permission-mode",
            "plan",
            "--strict-mcp-config",
            "--tools",
            if run.scout() {
                "WebSearch,WebFetch"
            } else if online {
                "Read,Grep,Glob,WebSearch,WebFetch"
            } else {
                "Read,Grep,Glob"
            },
            if run.research() {
                "--append-system-prompt"
            } else {
                "--system-prompt"
            },
            run.system_prompt,
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        if let Some(schema) = schema {
            args.extend(["--json-schema".to_string(), schema]);
        }
        if online {
            // Plan mode asks before going online; a headless run has nobody
            // to ask, so the two read-only web tools are allowed up front.
            args.extend([
                "--allowedTools".to_string(),
                "WebSearch,WebFetch".to_string(),
            ]);
        }
        let model = run.model_id();
        if let Some(m) = &model {
            args.extend(["--model".to_string(), m.clone()]);
        }
        if let Some(e) = run.effort() {
            args.extend(["--effort".to_string(), e]);
        }
        HeadlessSpec {
            program: "claude",
            args,
            stdin: Some(run.prompt.to_string()),
            cwd: run.workdir().to_path_buf(),
            env: Vec::new(),
            files: Vec::new(),
            last_message_file: None,
            reads_repo: !run.scout(),
            model: model.unwrap_or_default(),
        }
    }

    /// One cumulative `usage` block in the result envelope.
    fn usage(&self, stdout: &str) -> RunUsage {
        let n = |v: &Value, key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
        let Some(envelope) = envelope(stdout) else {
            return RunUsage::default();
        };
        let usage = envelope.get("usage").cloned().unwrap_or(Value::Null);
        RunUsage {
            input_tokens: n(&usage, "input_tokens"),
            cached_tokens: n(&usage, "cache_read_input_tokens")
                + n(&usage, "cache_creation_input_tokens"),
            output_tokens: n(&usage, "output_tokens"),
            cost_usd: envelope.get("total_cost_usd").and_then(Value::as_f64),
        }
    }

    fn ops(&self, stdout: &str, _last_message: Option<&str>) -> Result<DoppelOps, String> {
        let envelope = checked_envelope(stdout)?;
        let result_text = envelope.get("result").and_then(Value::as_str).unwrap_or("");
        envelope
            .get("structured_output")
            .and_then(|v| serde_json::from_value::<DoppelOps>(v.clone()).ok())
            .or_else(|| extract_ops(result_text))
            .ok_or_else(|| "claude returned no ops object".to_string())
    }

    fn prose(&self, stdout: &str, _last_message: Option<&str>) -> Result<String, String> {
        Ok(checked_envelope(stdout)?
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string())
    }

    /// The `rate_limit_event` a headless run emits: the highest of the
    /// reported windows (5-hour, weekly). None on an API-key login.
    fn plan_utilization(&self, stdout: &str) -> Option<f64> {
        json_lines(stdout)
            .filter(|e| e.get("type").and_then(Value::as_str) == Some("rate_limit_event"))
            .filter_map(|e| {
                e.get("rate_limit_info")?
                    .get("unifiedWindows")?
                    .as_object()?
                    .values()
                    .filter_map(|w| w.get("utilization")?.as_f64())
                    .reduce(f64::max)
            })
            .reduce(f64::max)
    }

    fn record_plan_readings(&self, stdout: &str) {
        for event in json_lines(stdout)
            .filter(|e| e.get("type").and_then(Value::as_str) == Some("rate_limit_event"))
        {
            crate::usage::record_claude_rate_limit(&event);
        }
    }

    /// The review gate's ship role (`review::gate::default_flags`) with git
    /// and gh narrowed to the subcommands a fix needs: edits are accepted,
    /// anything else (the project's checks included) asks, which shows as a
    /// waiting chip.
    fn fix_flags(&self, own: Option<&str>, _git_dir: Option<&str>) -> Option<String> {
        let mut flags: Vec<String> = Vec::new();
        // `--allowedTools` and `--disallowedTools` take any number of
        // values: the `=` form keeps the prompt after them from being read as
        // one more tool.
        if !has_flag(own, &["--allowedTools", "--allowed-tools"]) {
            flags.push(shell_single_quote(&format!("--allowedTools={FIX_ALLOWED}")));
        }
        if !has_flag(own, &["--disallowedTools", "--disallowed-tools"]) {
            flags.push(shell_single_quote(&format!(
                "--disallowedTools={FIX_DENIED}"
            )));
        }
        if !has_flag(
            own,
            &["--permission-mode", "--dangerously-skip-permissions"],
        ) {
            flags.push("--permission-mode acceptEdits".to_string());
        }
        (!flags.is_empty()).then(|| flags.join(" "))
    }
}

/// Tools a fix session may use without asking: commit, push and open the
/// pull request.
const FIX_ALLOWED: &str = "Bash(git status:*),Bash(git diff:*),Bash(git log:*),\
Bash(git add:*),Bash(git commit:*),Bash(git push:*),Bash(gh pr create:*),Bash(gh pr view:*)";
/// Never merges: the developer reviews the pull request.
const FIX_DENIED: &str = "Bash(gh pr merge:*)";

/// The final result envelope: the `type: "result"` event of a stream-json
/// run, or the whole output of a plain `--output-format json` run.
fn envelope(stdout: &str) -> Option<Value> {
    json_lines(stdout)
        .filter(|e| e.get("type").and_then(Value::as_str) == Some("result"))
        .last()
        .or_else(|| serde_json::from_str::<Value>(stdout.trim()).ok())
}

fn checked_envelope(stdout: &str) -> Result<Value, String> {
    let envelope = envelope(stdout).ok_or_else(|| "claude output has no result".to_string())?;
    if envelope.get("is_error").and_then(Value::as_bool) == Some(true) {
        let text = envelope.get("result").and_then(Value::as_str).unwrap_or("");
        return Err(format!("claude reported an error: {}", first_line(text)));
    }
    Ok(envelope)
}
