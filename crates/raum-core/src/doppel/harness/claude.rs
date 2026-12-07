//! Claude Code: `claude -p`, prompt on stdin, streamed JSON events.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{
    Capabilities, GateRun, HeadlessHarness, ModelTier, ReadOnly, RunRequest, SHIP_COMMANDS,
    SHIP_DENIED, extract_object, extract_ops, first_line, json_lines,
};
use crate::agent::AgentKind;
use crate::config::GateRole;
use crate::doppel::headless::{HeadlessSpec, RunUsage};
use crate::doppel::model::DoppelOps;
use crate::doppel::secrets::SECRET_PATH_GLOBS;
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
            // `Read(…)` deny rules, which `Grep` and `Glob` honour too.
            denies_secret_paths: true,
            ephemeral: true,
            reports_plan_use: true,
            reports_cost: true,
            // Its sandbox is not proven to hold a fix session or a reviewer
            // (see `worker_flags`): its permissions are tool lists, and the
            // user's own settings can widen them.
            isolated_worker: false,
            isolated_review: false,
        }
    }

    fn secret_deny_flags(&self) -> Option<String> {
        Some(format!(
            "--disallowedTools {}",
            shell_single_quote(&secret_read_denies())
        ))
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
    /// MCP server, whose tools `--tools` does not cover. A run that reads
    /// the project is denied its credential files ([`secret_read_denies`]),
    /// verified on Claude Code 2.1.334: `Read` and a `Grep` on the file are
    /// refused, a `Grep` over the project finds nothing in them and `Glob`
    /// does not list them. A digest gets
    /// `--tools ""`, which `claude --help` documents as "none": verified on
    /// Claude Code 2.1.334, whose `init` event then lists only the
    /// synthetic `StructuredOutput` tool `--json-schema` answers through.
    fn spec(&self, run: &RunRequest<'_>) -> HeadlessSpec {
        let schema = run.schema();
        let online = run.online();
        let mut args: Vec<String> = [
            "-p",
            // Streamed events rather than one envelope: the stream also
            // carries `rate_limit_event`, the real utilization of the user's
            // plan windows, which doppel paces itself by.
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--permission-mode",
            "plan",
            "--strict-mcp-config",
            // The user's own settings only. A repository's
            // `.claude/settings.json` could add hooks (commands run at
            // session start and around tools) or `env` such as a
            // different API base URL, and `-p` skips the trust prompt an
            // interactive session would show for it first.
            "--setting-sources",
            "user",
            "--tools",
            if run.digest() {
                ""
            } else if run.scout() {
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
        if run.reads_project() {
            let mut denies = secret_read_denies();
            if run.research() && !online {
                // Research without the web (the project switched
                // `research_web` off, plan 70 A7): the web tools are not
                // offered and refused besides.
                denies.push_str(",WebSearch,WebFetch");
            }
            args.extend(["--disallowedTools".to_string(), denies]);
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
            reads_repo: run.reads_project(),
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

    /// `--json-schema` puts the answer in `structured_output`; a run that
    /// wrote it as text instead still counts.
    fn answer(&self, stdout: &str, _last_message: Option<&str>) -> Result<Value, String> {
        let envelope = checked_envelope(stdout)?;
        if let Some(answer) = envelope.get("structured_output").filter(|v| v.is_object()) {
            return Ok(answer.clone());
        }
        let text = envelope.get("result").and_then(Value::as_str).unwrap_or("");
        extract_object(text).ok_or_else(|| "claude returned no JSON object".to_string())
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

    // No `worker_flags`: Claude Code's own bash sandbox is not proven to
    // hold a fix session (network denied, no unsandboxed escape, no MCP
    // servers, none of the user's settings widening it) by the sandbox
    // test, so `Capabilities::isolated_worker` stays false.

    fn gate_flags(&self, role: GateRole) -> &'static str {
        match role {
            GateRole::Ship => SHIP_GATE_FLAGS.as_str(),
            GateRole::Review => {
                "--allowedTools \"Bash(git log:*),Bash(git diff:*),Bash(git show:*),\
                 Bash(git status:*),Bash(gh pr view:*),Bash(gh pr diff:*)\" \
                 --disallowedTools \"Edit,Write,NotebookEdit\""
            }
        }
    }

    /// `claude -p '<prompt>' --append-system-prompt '<contract>' <flags>`
    fn gate_command(&self, run: &GateRun<'_>) -> String {
        format!(
            "claude -p {} --append-system-prompt {}{}",
            shell_single_quote(run.prompt),
            shell_single_quote(run.contract),
            run.flags_for(self)
        )
    }

    /// `CLAUDE.md` and `.claude/CLAUDE.md`; by default `AGENTS.md` (and
    /// `.claude/AGENTS.md`) only where a project has no `CLAUDE.md` (its
    /// `instructionFiles` setting, "claude-md-or-agents-md", as Claude Code
    /// 2.1.337 describes it). `CLAUDE.local.md` is the developer's private
    /// file and never a place to write to.
    fn project_instruction_files(&self) -> &'static [&'static [&'static str]] {
        &[
            &["CLAUDE.md", ".claude/CLAUDE.md"],
            &["AGENTS.md", ".claude/AGENTS.md"],
        ]
    }

    fn user_instruction_file(&self, home: &Path) -> Option<PathBuf> {
        Some(home.join(".claude").join("CLAUDE.md"))
    }

    /// `@path` anywhere in a `CLAUDE.md` pulls that file in.
    fn instruction_import(&self) -> Option<&'static str> {
        Some("@")
    }
}

/// A shipping gate reviewer's flags: edits in the checkout, the
/// [`SHIP_COMMANDS`] as prefix rules, the [`SHIP_DENIED`] as deny rules
/// (Claude Code's `*` matches anywhere in a rule; a deny wins over every
/// allow, and each command of a compound line is checked on its own), and no
/// edit inside a git directory — `.git/config` and `.git/hooks` would run
/// commands later on. Other commands it would have to ask for, and a `-p`
/// run cannot ask — except that `--permission-mode acceptEdits` also lets
/// plain file commands inside the checkout (`touch`, `rm`, `cp`, `mkdir`,
/// `date`, …) run without an allow rule. Those reach no network, but the
/// allow-list is not all that runs.
static SHIP_GATE_FLAGS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let allow: Vec<String> = SHIP_COMMANDS
        .iter()
        .map(|c| format!("Bash({c}:*)"))
        .collect();
    let deny: Vec<String> = SHIP_DENIED
        .iter()
        // The value is double-quoted on the command line.
        .map(|p| format!("Bash({})", p.replace('"', "\\\"")))
        .chain(std::iter::once("Edit(**/.git/**)".to_string()))
        .collect();
    format!(
        "--permission-mode acceptEdits --allowedTools \"{}\" --disallowedTools \"{}\"",
        allow.join(","),
        deny.join(",")
    )
});

/// One `--disallowedTools` value: a `Read(…)` deny rule per
/// [`SECRET_PATH_GLOBS`] entry, comma-separated. Claude Code applies `Read`
/// rules to every built-in tool that reads files: `Read` refuses the file,
/// `Grep` leaves it out of a search (and refuses it as its `path`), `Glob`
/// out of its listing. A deny rule wins over every allow rule and every
/// permission mode, the user's own settings included. `**/…` is relative to
/// the run's working directory (the project root), `~/…` to the home
/// directory.
fn secret_read_denies() -> String {
    SECRET_PATH_GLOBS
        .iter()
        .map(|glob| format!("Read({glob})"))
        .collect::<Vec<_>>()
        .join(",")
}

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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::doppel::headless::HeadlessMode;
    use crate::doppel::prompt::ops_schema;

    fn has_pair(args: &[String], flag: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    /// A digest can read nothing: no built-in tool (`--tools ""`), no MCP
    /// server, nothing allowed up front, and an empty working directory.
    /// The answer still comes back through `--json-schema`.
    #[test]
    fn a_digest_has_no_tools_at_all() {
        let schema = ops_schema();
        let s = ClaudeCode.spec(&RunRequest {
            mode: HeadlessMode::Digest { schema: &schema },
            model: None,
            system_prompt: "SYS",
            prompt: "EVIDENCE",
            project_root: Path::new("/repo"),
            scratch: Path::new("/state/doppel/p/runs/1"),
        });
        assert!(has_pair(&s.args, "--tools", ""));
        assert!(s.args.contains(&"--strict-mcp-config".to_string()));
        assert!(!s.args.contains(&"--mcp-config".to_string()));
        assert!(!s.args.contains(&"--allowedTools".to_string()));
        assert!(
            !s.args
                .iter()
                .any(|a| a.contains("Read") || a.contains("Web"))
        );
        assert!(has_pair(&s.args, "--permission-mode", "plan"));
        assert!(has_pair(&s.args, "--system-prompt", "SYS"));
        assert!(s.args.contains(&"--json-schema".to_string()));
        assert!(s.args.contains(&"--no-session-persistence".to_string()));
        assert_eq!(s.cwd, Path::new("/state/doppel/p/runs/1"));
        assert_eq!(s.stdin.as_deref(), Some("EVIDENCE"));
        assert!(!s.reads_repo);
    }

    /// Every run that reads the project is denied the credential files, by
    /// one `Read(…)` rule per glob; a scout and a digest read no files and
    /// get none.
    #[test]
    fn runs_that_read_the_project_are_denied_credential_files() {
        let schema = ops_schema();
        for mode in [
            HeadlessMode::Triage { schema: &schema },
            HeadlessMode::Research { web: true },
            HeadlessMode::Scout { schema: &schema },
            HeadlessMode::Digest { schema: &schema },
        ] {
            let run = RunRequest {
                mode,
                model: None,
                system_prompt: "SYS",
                prompt: "P",
                project_root: Path::new("/repo"),
                scratch: Path::new("/s"),
            };
            let s = ClaudeCode.spec(&run);
            let denies: Vec<&str> = s
                .args
                .windows(2)
                .filter(|w| w[0] == "--disallowedTools")
                .map(|w| w[1].as_str())
                .collect();
            if run.reads_project() {
                assert_eq!(denies.len(), 1, "{mode:?}");
                let rules: Vec<&str> = denies[0].split(',').collect();
                assert_eq!(rules.len(), SECRET_PATH_GLOBS.len());
                for (rule, glob) in rules.iter().zip(SECRET_PATH_GLOBS) {
                    assert_eq!(*rule, format!("Read({glob})"));
                }
                assert!(rules.contains(&"Read(**/.env)"));
                assert!(rules.contains(&"Read(~/.ssh/**)"));
                // Hooks and env from the repository's own settings stay out.
                assert!(has_pair(&s.args, "--setting-sources", "user"));
                // Read stays a tool: the rules narrow it, not remove it.
                assert!(s.args.iter().any(|a| a.starts_with("Read,Grep,Glob")));
            } else {
                assert!(denies.is_empty(), "{mode:?}");
            }
        }
    }
}
