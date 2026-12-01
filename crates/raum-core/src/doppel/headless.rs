//! Non-interactive ("headless") harness invocations for the observer.
//!
//! raum itself makes no outbound network calls; the observer is the user's
//! own harness binary, run once, read-only, outside tmux, with whatever auth
//! that harness already has. Each harness gets:
//!
//! | Harness     | Command                         | Read-only posture        | No session litter        |
//! |-------------|---------------------------------|--------------------------|--------------------------|
//! | Claude Code | `claude -p` (prompt on stdin)   | plan mode + read tools   | `--no-session-persistence` |
//! | Codex       | `codex exec -` (prompt on stdin)| `--sandbox read-only`    | `--ephemeral`            |
//! | OpenCode    | `opencode run <prompt>`         | built-in `plan` agent    | runs in a scratch dir    |
//!
//! "No session litter" matters: raum discovers a pane's transcript as "the
//! newest session in this directory", so an observer run that persisted a
//! session in the project root would be mistaken for the user's own.
//!
//! OpenCode has no ephemeral switch, so it runs in a scratch directory and
//! judges from the prompt alone (`reads_repo == false`).

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::model::DoppelOps;
use crate::agent::AgentKind;
use crate::harness::ModelOverride;

/// Env vars that must not leak into an observer run: they would make the
/// harness's raum hooks report the run as activity of a real pane.
pub const SCRUBBED_ENV: &[&str] = &["RAUM_SESSION", "RAUM_EVENT_SOCK", "RAUM_WORKTREE_ID"];

/// A fully-specified child process. The caller writes `files`, spawns
/// `program` with `args` in `cwd`, feeds `stdin`, and afterwards reads
/// `last_message_file` if set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadlessSpec {
    pub program: &'static str,
    pub args: Vec<String>,
    pub stdin: Option<String>,
    pub cwd: PathBuf,
    /// Files to create before spawning (path, contents).
    pub files: Vec<(PathBuf, String)>,
    /// Where the harness writes its final message, when not on stdout.
    pub last_message_file: Option<PathBuf>,
    /// Whether the observer can read the repository with its own tools.
    pub reads_repo: bool,
    /// Model id passed to the harness, for the run record. Empty = harness default.
    pub model: String,
}

/// The cheap tier used when the user has not pinned a model.
///
/// Full model ids rather than aliases: an alias such as `haiku` is resolved
/// by the installed CLI and has been observed to land on a larger model.
/// OpenCode model ids are provider-qualified and user-specific, so it runs
/// its configured default unless the user pins one.
pub fn default_observer_model(kind: AgentKind) -> Option<ModelOverride> {
    let (model, effort) = match kind {
        AgentKind::ClaudeCode => ("claude-haiku-5-5", None),
        AgentKind::Codex => ("gpt-6-luna", Some("low")),
        AgentKind::OpenCode | AgentKind::Shell => return None,
    };
    Some(ModelOverride {
        model: model.to_string(),
        effort: effort.map(str::to_string),
    })
}

/// What a headless run is for.
#[derive(Debug, Clone, Copy)]
pub enum HeadlessMode<'a> {
    /// The cheap, constant triage turn: answer is a JSON object matching
    /// `schema`, the harness's own system prompt is replaced, tools are
    /// limited to reading files.
    Triage { schema: &'a Value },
    /// A cheap research scout: like triage (JSON answer, our system prompt)
    /// but with web search and fetch, because its job is to look things up.
    Scout { schema: &'a Value },
    /// A stronger agent investigating one question: answer is prose, the
    /// harness keeps its own system prompt (ours is appended) and may also
    /// search the web. Still read-only.
    Research,
}

/// Build the headless command for `kind`. `None` for [`AgentKind::Shell`].
///
/// `scratch` is a raum-owned directory (the project's doppel state dir) used
/// for the schema / last-message files and as OpenCode's triage directory.
pub fn headless_spec(
    kind: AgentKind,
    mode: HeadlessMode<'_>,
    model: Option<&ModelOverride>,
    system_prompt: &str,
    prompt: &str,
    project_root: &Path,
    scratch: &Path,
) -> Option<HeadlessSpec> {
    let model_id = model
        .map(|m| m.model.trim())
        .filter(|m| !m.is_empty())
        .map(str::to_string);
    let effort = model
        .and_then(|m| m.effort.as_deref())
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_string);
    let schema_text = match mode {
        HeadlessMode::Triage { schema } | HeadlessMode::Scout { schema } => {
            Some(schema.to_string())
        }
        HeadlessMode::Research => None,
    };
    let research = schema_text.is_none();
    let online = !matches!(mode, HeadlessMode::Triage { .. });
    // A scout reads pages anyone can write. It gets no way to read the
    // project while it does: no file tools, and an empty working directory.
    // What it needs to know about the code is in its brief.
    let scout = matches!(mode, HeadlessMode::Scout { .. });
    let project_root = if scout { scratch } else { project_root };

    match kind {
        AgentKind::ClaudeCode => {
            let mut args: Vec<String> = [
                "-p",
                // Streamed events rather than one envelope: the stream also
                // carries `rate_limit_event`, the real utilization of the
                // user's plan windows, which Doppel paces itself by.
                "--output-format",
                "stream-json",
                "--verbose",
                "--no-session-persistence",
                "--permission-mode",
                "plan",
                "--tools",
                if scout {
                    "WebSearch,WebFetch"
                } else if online {
                    "Read,Grep,Glob,WebSearch,WebFetch"
                } else {
                    "Read,Grep,Glob"
                },
                if research {
                    "--append-system-prompt"
                } else {
                    "--system-prompt"
                },
                system_prompt,
            ]
            .iter()
            .map(ToString::to_string)
            .collect();
            if let Some(schema) = &schema_text {
                args.extend(["--json-schema".to_string(), schema.clone()]);
            }
            if online {
                // Plan mode asks before going online; a headless run has
                // nobody to ask, so the two read-only web tools are allowed
                // up front.
                args.extend([
                    "--allowedTools".to_string(),
                    "WebSearch,WebFetch".to_string(),
                ]);
            }
            if let Some(m) = &model_id {
                args.extend(["--model".to_string(), m.clone()]);
            }
            if let Some(e) = &effort {
                args.extend(["--effort".to_string(), e.clone()]);
            }
            Some(HeadlessSpec {
                program: "claude",
                args,
                stdin: Some(prompt.to_string()),
                cwd: project_root.to_path_buf(),
                files: Vec::new(),
                last_message_file: None,
                reads_repo: !scout,
                model: model_id.unwrap_or_default(),
            })
        }
        AgentKind::Codex => {
            let schema_file = scratch.join("observer-schema.json");
            let out_file = scratch.join(if research {
                "research-last-message.txt"
            } else {
                "observer-last-message.json"
            });
            let mut args: Vec<String> = Vec::new();
            if online {
                // A top-level flag: it has to come before the subcommand.
                args.push("--search".into());
            }
            args.extend([
                "exec".into(),
                "--sandbox".into(),
                "read-only".into(),
                "--ephemeral".into(),
                "--skip-git-repo-check".into(),
                "--color".into(),
                "never".into(),
                // JSONL on stdout: the only place Codex reports token usage.
                "--json".into(),
                "--output-last-message".into(),
                out_file.to_string_lossy().into_owned(),
            ]);
            if schema_text.is_some() {
                args.extend([
                    "--output-schema".to_string(),
                    schema_file.to_string_lossy().into_owned(),
                ]);
            }
            if let Some(m) = &model_id {
                args.extend(["--model".to_string(), m.clone()]);
            }
            if let Some(e) = &effort {
                args.extend(["-c".to_string(), format!("model_reasoning_effort=\"{e}\"")]);
            }
            // `-` = read the prompt from stdin.
            args.push("-".into());
            Some(HeadlessSpec {
                program: "codex",
                args,
                stdin: Some(format!("{system_prompt}\n\n{prompt}")),
                cwd: project_root.to_path_buf(),
                files: schema_text
                    .map(|text| vec![(schema_file, text)])
                    .unwrap_or_default(),
                last_message_file: Some(out_file),
                reads_repo: !scout,
                model: model_id.unwrap_or_default(),
            })
        }
        AgentKind::OpenCode => {
            let mut args: Vec<String> = vec![
                "run".into(),
                "--agent".into(),
                "plan".into(),
                "--format".into(),
                "json".into(),
            ];
            if let Some(m) = &model_id {
                args.extend(["--model".to_string(), m.clone()]);
            }
            // No schema flag: the contract rides in the prompt.
            args.push(match &schema_text {
                Some(schema) => format!(
                    "{system_prompt}\n\n{prompt}\n\nAnswer with ONE JSON object and nothing \
else. It must validate against this JSON Schema:\n{schema}"
                ),
                None => format!("{system_prompt}\n\n{prompt}"),
            });
            Some(HeadlessSpec {
                program: "opencode",
                args,
                stdin: None,
                // Triage judges from the prompt alone, in a scratch dir, so it
                // leaves no session behind in the project. Research has to
                // read the repository and therefore runs in it.
                cwd: if online {
                    project_root.to_path_buf()
                } else {
                    scratch.to_path_buf()
                },
                files: Vec::new(),
                last_message_file: None,
                reads_repo: online && !scout,
                model: model_id.unwrap_or_default(),
            })
        }
        AgentKind::Shell => None,
    }
}

/// What one headless run consumed, as the harness itself reported it.
/// Tokens are always known for Claude Code, Codex and OpenCode; cost only
/// when the harness prices its own run (Claude Code, OpenCode).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RunUsage {
    /// Uncached prompt tokens.
    pub input_tokens: u64,
    /// Prompt tokens served from or written to the provider's cache.
    pub cached_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

impl RunUsage {
    /// Read usage out of a finished run's stdout.
    pub fn parse(kind: AgentKind, stdout: &str) -> Self {
        let n = |v: &Value, key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
        match kind {
            // One JSON envelope with a cumulative `usage` block.
            AgentKind::ClaudeCode => {
                let Some(envelope) = claude_envelope(stdout) else {
                    return Self::default();
                };
                let usage = envelope.get("usage").cloned().unwrap_or(Value::Null);
                Self {
                    input_tokens: n(&usage, "input_tokens"),
                    cached_tokens: n(&usage, "cache_read_input_tokens")
                        + n(&usage, "cache_creation_input_tokens"),
                    output_tokens: n(&usage, "output_tokens"),
                    cost_usd: envelope.get("total_cost_usd").and_then(Value::as_f64),
                }
            }
            // JSONL; every `turn.completed` carries that turn's usage.
            AgentKind::Codex => json_lines(stdout)
                .filter(|e| e.get("type").and_then(Value::as_str) == Some("turn.completed"))
                .filter_map(|e| e.get("usage").cloned())
                .fold(Self::default(), |mut acc, usage| {
                    let cached = n(&usage, "cached_input_tokens");
                    acc.input_tokens += n(&usage, "input_tokens").saturating_sub(cached);
                    acc.cached_tokens += cached + n(&usage, "cache_write_input_tokens");
                    acc.output_tokens += n(&usage, "output_tokens");
                    acc
                }),
            // JSONL; `step_finish` parts carry tokens and cost per step.
            AgentKind::OpenCode => json_lines(stdout)
                .filter_map(|e| e.get("part").cloned())
                .filter(|part| part.get("tokens").is_some())
                .fold(Self::default(), |mut acc, part| {
                    let tokens = &part["tokens"];
                    acc.input_tokens += n(tokens, "input");
                    acc.output_tokens += n(tokens, "output") + n(tokens, "reasoning");
                    if let Some(cache) = tokens.get("cache") {
                        acc.cached_tokens += n(cache, "read") + n(cache, "write");
                    }
                    if let Some(cost) = part.get("cost").and_then(Value::as_f64) {
                        acc.cost_usd = Some(acc.cost_usd.unwrap_or(0.0) + cost);
                    }
                    acc
                }),
            AgentKind::Shell => Self::default(),
        }
    }

    pub fn total_tokens(&self) -> u64 {
        self.input_tokens + self.cached_tokens + self.output_tokens
    }
}

/// Claude Code's final result envelope: the `type: "result"` event of a
/// stream-json run, or the whole output of a plain `--output-format json`
/// run.
fn claude_envelope(stdout: &str) -> Option<Value> {
    json_lines(stdout)
        .filter(|e| e.get("type").and_then(Value::as_str) == Some("result"))
        .last()
        .or_else(|| serde_json::from_str::<Value>(stdout.trim()).ok())
}

/// How much of the user's plan is used, as a fraction (0.29 = 29 %), read
/// from the `rate_limit_event` a headless Claude Code run emits. The highest
/// of the reported windows (5-hour, weekly); `None` when the run reported
/// none — an API-key login, or another harness.
pub fn plan_utilization(kind: AgentKind, stdout: &str) -> Option<f64> {
    if kind != AgentKind::ClaudeCode {
        return None;
    }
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

fn json_lines(stdout: &str) -> impl Iterator<Item = Value> + '_ {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
}

/// What an observer run produced.
#[derive(Debug, Clone, PartialEq)]
pub struct HeadlessOutput {
    pub ops: DoppelOps,
    pub usage: RunUsage,
}

impl HeadlessOutput {
    /// Parse a finished run. `last_message` is the content of
    /// [`HeadlessSpec::last_message_file`] when there is one.
    pub fn parse(
        kind: AgentKind,
        stdout: &str,
        last_message: Option<&str>,
    ) -> Result<Self, String> {
        let usage = RunUsage::parse(kind, stdout);
        match kind {
            AgentKind::ClaudeCode => parse_claude(stdout, usage),
            AgentKind::Codex => last_message
                .and_then(extract_ops)
                .or_else(|| extract_ops(&codex_text(stdout)))
                .map(|ops| Self { ops, usage })
                .ok_or_else(|| "codex returned no ops object".to_string()),
            AgentKind::OpenCode => extract_ops(&opencode_text(stdout))
                .or_else(|| extract_ops(stdout))
                .map(|ops| Self { ops, usage })
                .ok_or_else(|| "opencode returned no ops object".to_string()),
            AgentKind::Shell => Err("shell is not a harness".to_string()),
        }
    }
}

/// Prose answer of a [`HeadlessMode::Research`] run, plus its cost when the
/// harness reports one.
pub fn parse_research(
    kind: AgentKind,
    stdout: &str,
    last_message: Option<&str>,
) -> Result<(String, RunUsage), String> {
    let text = match kind {
        AgentKind::ClaudeCode => {
            let envelope =
                claude_envelope(stdout).ok_or_else(|| "claude output has no result".to_string())?;
            let text = envelope
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if envelope.get("is_error").and_then(Value::as_bool) == Some(true) {
                return Err(format!("claude reported an error: {}", first_line(&text)));
            }
            text
        }
        AgentKind::Codex => match last_message.map(str::trim).filter(|m| !m.is_empty()) {
            Some(message) => message.to_string(),
            None => codex_text(stdout),
        },
        AgentKind::OpenCode => opencode_text(stdout),
        AgentKind::Shell => return Err("shell is not a harness".to_string()),
    };
    let text = text.trim();
    if text.is_empty() {
        return Err("the research agent returned nothing".to_string());
    }
    Ok((text.to_string(), RunUsage::parse(kind, stdout)))
}

/// The agent messages of `codex exec --json` output, newest last.
fn codex_text(stdout: &str) -> String {
    json_lines(stdout)
        .filter_map(|e| {
            let item = e.get("item")?;
            (item.get("type")?.as_str()? == "agent_message")
                .then(|| item.get("text")?.as_str().map(str::to_string))?
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_claude(stdout: &str, usage: RunUsage) -> Result<HeadlessOutput, String> {
    let envelope =
        claude_envelope(stdout).ok_or_else(|| "claude output has no result".to_string())?;
    let result_text = envelope.get("result").and_then(Value::as_str).unwrap_or("");
    if envelope.get("is_error").and_then(Value::as_bool) == Some(true) {
        return Err(format!(
            "claude reported an error: {}",
            first_line(result_text)
        ));
    }
    let ops = envelope
        .get("structured_output")
        .and_then(|v| serde_json::from_value::<DoppelOps>(v.clone()).ok())
        .or_else(|| extract_ops(result_text))
        .ok_or_else(|| "claude returned no ops object".to_string())?;
    Ok(HeadlessOutput { ops, usage })
}

/// Concatenate the assistant text parts of `opencode run --format json`
/// output (one JSON event per line).
fn opencode_text(stdout: &str) -> String {
    let mut text = String::new();
    for line in stdout.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let part = event.get("part").unwrap_or(&event);
        let is_text = [&event, part]
            .iter()
            .any(|v| v.get("type").and_then(Value::as_str) == Some("text"));
        if let (true, Some(t)) = (is_text, part.get("text").and_then(Value::as_str)) {
            text.push_str(t);
        }
    }
    text
}

/// Find the last JSON object carrying an `ops` array anywhere in `text`.
/// Tolerates prose and code fences around it — cheap models add both.
fn extract_ops(text: &str) -> Option<DoppelOps> {
    let mut found = None;
    let mut from = 0;
    while let Some(rel) = text[from..].find('{') {
        let start = from + rel;
        let mut stream = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>();
        match stream.next() {
            Some(Ok(value)) if value.get("ops").is_some_and(Value::is_array) => {
                if let Ok(ops) = serde_json::from_value::<DoppelOps>(value) {
                    found = Some(ops);
                }
                from = start + stream.byte_offset().max(1);
            }
            _ => from = start + 1,
        }
    }
    found
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doppel::prompt::ops_schema;

    fn spec(kind: AgentKind, model: Option<&ModelOverride>) -> HeadlessSpec {
        headless_spec(
            kind,
            HeadlessMode::Triage {
                schema: &ops_schema(),
            },
            model,
            "SYS",
            "PROMPT",
            Path::new("/repo"),
            Path::new("/state/doppel/p"),
        )
        .unwrap()
    }

    fn has_pair(args: &[String], flag: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    #[test]
    fn claude_is_read_only_ephemeral_and_takes_the_prompt_on_stdin() {
        let m = default_observer_model(AgentKind::ClaudeCode);
        let s = spec(AgentKind::ClaudeCode, m.as_ref());
        assert_eq!(s.program, "claude");
        assert_eq!(s.cwd, PathBuf::from("/repo"));
        assert_eq!(s.stdin.as_deref(), Some("PROMPT"));
        assert!(s.args.contains(&"--no-session-persistence".to_string()));
        assert!(has_pair(&s.args, "--output-format", "stream-json"));
        assert!(s.args.contains(&"--verbose".to_string()));
        assert!(has_pair(&s.args, "--permission-mode", "plan"));
        assert!(has_pair(&s.args, "--tools", "Read,Grep,Glob"));
        assert!(has_pair(&s.args, "--system-prompt", "SYS"));
        assert!(has_pair(&s.args, "--model", "claude-haiku-5-5"));
        assert!(!s.args.contains(&"--effort".to_string()));
        assert!(s.reads_repo);
    }

    #[test]
    fn codex_is_sandboxed_ephemeral_and_writes_schema_and_last_message() {
        let m = default_observer_model(AgentKind::Codex);
        let s = spec(AgentKind::Codex, m.as_ref());
        assert_eq!(s.program, "codex");
        assert_eq!(s.args[0], "exec");
        assert_eq!(s.args.last().map(String::as_str), Some("-"));
        assert!(has_pair(&s.args, "--sandbox", "read-only"));
        assert!(s.args.contains(&"--ephemeral".to_string()));
        assert!(has_pair(&s.args, "--model", "gpt-6-luna"));
        assert!(has_pair(&s.args, "-c", "model_reasoning_effort=\"low\""));
        assert!(has_pair(
            &s.args,
            "--output-schema",
            "/state/doppel/p/observer-schema.json"
        ));
        assert_eq!(s.files.len(), 1);
        assert_eq!(s.stdin.as_deref(), Some("SYS\n\nPROMPT"));
        assert_eq!(
            s.last_message_file,
            Some(PathBuf::from("/state/doppel/p/observer-last-message.json"))
        );
    }

    #[test]
    fn opencode_runs_in_scratch_with_plan_agent_and_default_model() {
        let s = spec(
            AgentKind::OpenCode,
            default_observer_model(AgentKind::OpenCode).as_ref(),
        );
        assert_eq!(s.cwd, PathBuf::from("/state/doppel/p"));
        assert!(has_pair(&s.args, "--agent", "plan"));
        assert!(!s.args.contains(&"--model".to_string()));
        assert!(s.args.last().unwrap().contains("JSON Schema"));
        assert!(!s.reads_repo);
        assert!(s.stdin.is_none());

        let pinned = ModelOverride {
            model: "anthropic/claude-haiku-5-5".into(),
            effort: None,
        };
        let s = spec(AgentKind::OpenCode, Some(&pinned));
        assert!(has_pair(&s.args, "--model", "anthropic/claude-haiku-5-5"));
    }

    #[test]
    fn shell_has_no_observer() {
        assert!(
            headless_spec(
                AgentKind::Shell,
                HeadlessMode::Research,
                None,
                "",
                "",
                Path::new("/"),
                Path::new("/")
            )
            .is_none()
        );
    }

    fn research(kind: AgentKind, model: Option<&ModelOverride>) -> HeadlessSpec {
        headless_spec(
            kind,
            HeadlessMode::Research,
            model,
            "SYS",
            "QUESTION",
            Path::new("/repo"),
            Path::new("/state/doppel/p"),
        )
        .unwrap()
    }

    #[test]
    fn research_is_read_only_prose_on_the_harness_default_model() {
        let c = research(AgentKind::ClaudeCode, None);
        assert!(has_pair(&c.args, "--permission-mode", "plan"));
        assert!(has_pair(
            &c.args,
            "--tools",
            "Read,Grep,Glob,WebSearch,WebFetch"
        ));
        assert!(has_pair(&c.args, "--append-system-prompt", "SYS"));
        assert!(!c.args.contains(&"--json-schema".to_string()));
        assert!(!c.args.contains(&"--model".to_string()));
        assert!(c.args.contains(&"--no-session-persistence".to_string()));

        let x = research(AgentKind::Codex, None);
        assert!(has_pair(&x.args, "--sandbox", "read-only"));
        assert!(!x.args.contains(&"--output-schema".to_string()));
        assert!(x.files.is_empty());
        assert_eq!(
            x.last_message_file,
            Some(PathBuf::from("/state/doppel/p/research-last-message.txt"))
        );

        let o = research(AgentKind::OpenCode, None);
        assert_eq!(o.cwd, PathBuf::from("/repo"));
        assert!(o.reads_repo);
        assert_eq!(o.args.last().map(String::as_str), Some("SYS\n\nQUESTION"));
    }

    #[test]
    fn a_scout_is_triage_that_may_go_online() {
        let scout = |kind| {
            headless_spec(
                kind,
                HeadlessMode::Scout {
                    schema: &ops_schema(),
                },
                default_observer_model(kind).as_ref(),
                "SYS",
                "PACKAGE",
                Path::new("/repo"),
                Path::new("/state/doppel/p"),
            )
            .unwrap()
        };
        // A scout reads pages anyone can write: it gets the web and
        // nothing of the project — no file tools, an empty directory.
        let c = scout(AgentKind::ClaudeCode);
        assert!(has_pair(&c.args, "--tools", "WebSearch,WebFetch"));
        assert_eq!(c.cwd, PathBuf::from("/state/doppel/p"));
        assert!(!c.reads_repo);
        assert!(has_pair(&c.args, "--allowedTools", "WebSearch,WebFetch"));
        assert!(has_pair(&c.args, "--system-prompt", "SYS"));
        assert!(c.args.contains(&"--json-schema".to_string()));
        assert!(has_pair(&c.args, "--model", "claude-haiku-5-5"));
        assert!(has_pair(&c.args, "--permission-mode", "plan"));

        let x = scout(AgentKind::Codex);
        assert_eq!(&x.args[..2], ["--search", "exec"]);
        assert!(has_pair(&x.args, "--sandbox", "read-only"));
        assert!(x.args.contains(&"--output-schema".to_string()));
        assert_eq!(x.cwd, PathBuf::from("/state/doppel/p"));
        assert_eq!(
            scout(AgentKind::OpenCode).cwd,
            PathBuf::from("/state/doppel/p")
        );

        // Triage stays offline.
        let t = spec(AgentKind::Codex, None);
        assert_eq!(t.args[0], "exec");
        let t = spec(AgentKind::ClaudeCode, None);
        assert!(!t.args.contains(&"--allowedTools".to_string()));
    }

    #[test]
    fn research_output_is_the_prose_answer() {
        let claude =
            r#"{"is_error":false,"result":" Reachable via src/a.ts:8. ","total_cost_usd":0.2}"#;
        let (text, usage) = parse_research(AgentKind::ClaudeCode, claude, None).unwrap();
        assert_eq!(text, "Reachable via src/a.ts:8.");
        assert_eq!(usage.cost_usd, Some(0.2));
        assert_eq!(
            parse_research(AgentKind::Codex, "noise", Some("Not reachable.\n"))
                .unwrap()
                .0,
            "Not reachable."
        );
        assert!(parse_research(AgentKind::Codex, "noise", None).is_err());
        let failed = r#"{"is_error":true,"result":"Credit balance is too low"}"#;
        assert!(parse_research(AgentKind::ClaudeCode, failed, None).is_err());
    }

    #[test]
    fn claude_envelope_prefers_structured_output_and_reports_cost() {
        let out = r#"{"is_error":false,"result":"ignored","total_cost_usd":0.0012,
            "structured_output":{"ops":[{"op":"add","title":"T"}]}}"#;
        let parsed = HeadlessOutput::parse(AgentKind::ClaudeCode, out, None).unwrap();
        assert_eq!(parsed.ops.ops[0].title.as_deref(), Some("T"));
        assert_eq!(parsed.usage.cost_usd, Some(0.0012));

        let fallback = r#"{"is_error":false,"result":"Sure:\n```json\n{\"ops\":[]}\n```"}"#;
        let parsed = HeadlessOutput::parse(AgentKind::ClaudeCode, fallback, None).unwrap();
        assert!(parsed.ops.ops.is_empty());
    }

    #[test]
    fn claude_error_envelope_is_an_error() {
        let out = r#"{"is_error":true,"result":"Credit balance is too low\nmore"}"#;
        let err = HeadlessOutput::parse(AgentKind::ClaudeCode, out, None).unwrap_err();
        assert!(err.contains("Credit balance is too low"));
        assert!(!err.contains("more"));
    }

    #[test]
    fn codex_reads_the_last_message_file() {
        let parsed = HeadlessOutput::parse(
            AgentKind::Codex,
            "noise on stdout",
            Some(r#"{"ops":[{"op":"resolve","id":"aaaaaa","note":"n"}]}"#),
        )
        .unwrap();
        assert_eq!(parsed.ops.ops[0].op, "resolve");
        assert!(HeadlessOutput::parse(AgentKind::Codex, "noise", None).is_err());
    }

    #[test]
    fn opencode_text_parts_are_joined_before_extraction() {
        let out = concat!(
            r#"{"type":"step_start","part":{"type":"step-start"}}"#,
            "\n",
            r#"{"type":"text","part":{"type":"text","text":"Here you go: {\"ops\":"}}"#,
            "\n",
            r#"{"type":"text","part":{"type":"text","text":"[{\"op\":\"retire\",\"id\":\"bbbbbb\"}]}"}}"#,
            "\n",
        );
        let parsed = HeadlessOutput::parse(AgentKind::OpenCode, out, None).unwrap();
        assert_eq!(parsed.ops.ops[0].op, "retire");
    }

    #[test]
    fn usage_is_read_from_each_harness_own_report() {
        let claude = r#"{"result":"x","total_cost_usd":0.0131,"usage":{"input_tokens":12,
            "cache_creation_input_tokens":5556,"cache_read_input_tokens":100,"output_tokens":67}}"#;
        assert_eq!(
            RunUsage::parse(AgentKind::ClaudeCode, claude),
            RunUsage {
                input_tokens: 12,
                cached_tokens: 5656,
                output_tokens: 67,
                cost_usd: Some(0.0131)
            }
        );

        // Recorded from `codex exec --json` (codex-cli 0.166): cached input
        // is a subset of input, and there may be several turns.
        let codex = concat!(
            r#"{"type":"thread.started","thread_id":"t"}"#,
            "\n",
            r#"{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"{\"ops\":[]}"}}"#,
            "\n",
            r#"{"type":"turn.completed","usage":{"input_tokens":20560,"cached_input_tokens":560,"cache_write_input_tokens":0,"output_tokens":5,"reasoning_output_tokens":0}}"#,
            "\n",
            r#"{"type":"turn.completed","usage":{"input_tokens":100,"cached_input_tokens":0,"output_tokens":1}}"#,
        );
        let usage = RunUsage::parse(AgentKind::Codex, codex);
        assert_eq!(
            (usage.input_tokens, usage.cached_tokens, usage.output_tokens),
            (20_100, 560, 6)
        );
        assert_eq!(usage.cost_usd, None);
        assert_eq!(usage.total_tokens(), 20_666);
        // Without the last-message file the ops still come from the stream.
        assert!(
            HeadlessOutput::parse(AgentKind::Codex, codex, None)
                .unwrap()
                .ops
                .ops
                .is_empty()
        );

        let opencode = concat!(
            r#"{"type":"step_finish","part":{"type":"step-finish","cost":0.002,"tokens":{"input":900,"output":40,"reasoning":10,"cache":{"read":300,"write":0}}}}"#,
            "\n",
            r#"{"type":"step_finish","part":{"type":"step-finish","cost":0.001,"tokens":{"input":100,"output":5,"reasoning":0,"cache":{"read":0,"write":50}}}}"#,
        );
        let usage = RunUsage::parse(AgentKind::OpenCode, opencode);
        assert_eq!(
            (usage.input_tokens, usage.cached_tokens, usage.output_tokens),
            (1000, 350, 55)
        );
        assert!((usage.cost_usd.unwrap() - 0.003).abs() < 1e-9);

        assert_eq!(
            RunUsage::parse(AgentKind::ClaudeCode, "not json"),
            RunUsage::default()
        );
    }

    #[test]
    fn a_streamed_claude_run_yields_ops_usage_and_plan_utilization() {
        // Shapes recorded from `claude -p --output-format stream-json --verbose`.
        let stream = concat!(
            r#"{"type":"system","subtype":"init"}"#,
            "\n",
            r#"{"type":"assistant","message":{"content":[]}}"#,
            "\n",
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1796263200,"rateLimitType":"seven_day","unifiedWindows":{"seven_day":{"utilization":0.29,"resetsAt":1796263200,"status":"allowed"},"five_hour":{"utilization":0.61,"status":"allowed"}}}}"#,
            "\n",
            r#"{"type":"result","subtype":"success","is_error":false,"result":"","total_cost_usd":0.0012,"usage":{"input_tokens":2,"cache_creation_input_tokens":500,"cache_read_input_tokens":0,"output_tokens":40},"structured_output":{"reply":null,"ops":[{"op":"retire","id":"aaaaaa"}]}}"#,
            "\n",
        );
        let parsed = HeadlessOutput::parse(AgentKind::ClaudeCode, stream, None).unwrap();
        assert_eq!(parsed.ops.ops[0].op, "retire");
        assert_eq!(parsed.usage.output_tokens, 40);
        assert_eq!(parsed.usage.cost_usd, Some(0.0012));
        // The fullest window is what matters for backing off.
        assert_eq!(plan_utilization(AgentKind::ClaudeCode, stream), Some(0.61));
        assert_eq!(plan_utilization(AgentKind::Codex, stream), None);
        // No event (an API-key login): unknown, not zero.
        assert_eq!(
            plan_utilization(AgentKind::ClaudeCode, r#"{"type":"result","result":"x"}"#),
            None
        );
    }

    #[test]
    fn extract_ops_takes_the_last_object_and_skips_unrelated_json() {
        let text = r#"{"x":1} first {"ops":[{"op":"add"}]} then {"ops":[]} end {"#;
        assert_eq!(extract_ops(text), Some(DoppelOps::default()));
        assert_eq!(extract_ops("no json here"), None);
        assert_eq!(extract_ops(r#"{"ops":"nope"}"#), None);
    }
}
