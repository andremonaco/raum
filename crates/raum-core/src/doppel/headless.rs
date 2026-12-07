//! Non-interactive ("headless") harness runs for doppel.
//!
//! raum itself makes no outbound network calls; doppel is the user's own
//! harness binary, run once, read-only, outside tmux, with whatever auth that
//! harness already has. How each harness is run, kept read-only and read
//! back is its [`HeadlessHarness`](super::harness::HeadlessHarness) impl;
//! this module holds the shared types and kind-keyed entry points that
//! delegate to it.
//!
//! | Harness     | Command                         | Read-only                              | No session litter          |
//! |-------------|---------------------------------|----------------------------------------|----------------------------|
//! | Claude Code | `claude -p` (prompt on stdin)   | plan mode, reading tools only, no MCP  | `--no-session-persistence` |
//! | Codex       | `codex exec -` (prompt on stdin)| `raum_read` profile (`:read-only`, secrets denied); no apps, plugins, MCP or image viewer | `--ephemeral`      |
//! | OpenCode    | `opencode run` (prompt on stdin)| raum's deny-all agent, reading tools only | `OPENCODE_DB=:memory:` |
//!
//! "No session litter" matters: raum discovers a pane's transcript as "the
//! newest session in this directory", so a doppel run that persisted a
//! session in the project root would be mistaken for the user's own.
//!
//! A [`HeadlessMode::Digest`] run (hydration) is stricter still: no tools
//! at all — Claude Code `--tools ""`, Codex without shell or image viewer,
//! OpenCode's deny-all agent with nothing allowed — in an empty directory.
//!
//! A run that reads the project is kept out of credential files where the
//! harness can enforce it: Claude Code denies them to `Read`, `Grep` and
//! `Glob`; OpenCode to `read` only; Codex cannot
//! ([`Capabilities::denies_secret_paths`](super::harness::Capabilities::denies_secret_paths)).

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::harness::{ModelTier, RunRequest, harness_for};
use super::model::DoppelOps;
use crate::agent::AgentKind;
use crate::config::DoppelConfig;
use crate::harness::ModelOverride;
use crate::usage::{PriceTable, Usage};

/// Env vars that must not leak into a doppel run: they would make the
/// harness's raum hooks report the run as activity of a real pane.
pub const SCRUBBED_ENV: &[&str] = &["RAUM_SESSION", "RAUM_EVENT_SOCK", "RAUM_WORKTREE_ID"];

/// A fully-specified child process. The caller writes `files`, spawns
/// `program` with `args` and `env` in `cwd`, feeds `stdin`, and afterwards
/// reads `last_message_file` if set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadlessSpec {
    pub program: &'static str,
    pub args: Vec<String>,
    pub stdin: Option<String>,
    pub cwd: PathBuf,
    /// Extra environment for the child, on top of raum's own.
    pub env: Vec<(String, String)>,
    /// Files to create before spawning (path, contents).
    pub files: Vec<(PathBuf, String)>,
    /// Where the harness writes its final message, when not on stdout.
    pub last_message_file: Option<PathBuf>,
    /// Whether the run can read the repository with its own tools.
    pub reads_repo: bool,
    /// Model id passed to the harness, for the run record. Empty = harness default.
    pub model: String,
}

/// The cheap tier used when the user has not pinned a model; `None` when
/// the harness has no safe default (OpenCode) or is not one (Shell).
pub fn default_observer_model(kind: AgentKind) -> Option<ModelOverride> {
    harness_for(kind)?.default_model(ModelTier::Cheap)
}

/// What a headless run is for.
#[derive(Debug, Clone, Copy)]
pub enum HeadlessMode<'a> {
    /// The cheap, constant triage turn: answer is a JSON object matching
    /// `schema`, the harness's own system prompt is replaced, tools are
    /// limited to reading files.
    Triage { schema: &'a Value },
    /// A cheap research scout: like triage (JSON answer, our system prompt)
    /// but with the web instead of the project's files, because its job is
    /// to look things up.
    Scout { schema: &'a Value },
    /// A stronger agent investigating one question: answer is prose, the
    /// harness keeps its own system prompt (ours is added). Still
    /// read-only. `web`: it may also search and read the web; without it
    /// no harness offers a web tool. Research the developer clicked always
    /// has it, and one doppel starts on its own has it unless the developer
    /// switched that off ([`research_web`]). A report from a run with the
    /// web counts as outside text (plan 70 A7, revised 2026-12-07).
    Research { web: bool },
    /// Getting to know a project (hydration): like triage (JSON answer, our
    /// system prompt) but with no tools of any kind — no files, no shell, no
    /// web, no MCP — in an empty directory. raum reads the docs, chats and
    /// infrastructure files itself and redacts them before they go into the
    /// prompt, so the run can see nothing that did not pass redaction, on
    /// every harness alike.
    Digest { schema: &'a Value },
}

/// Whether an investigation may use the web ([`HeadlessMode::Research`]):
/// always when the developer clicked it (`clicked`); when doppel starts it
/// on its own, as the project's `research_web` says (on by default; the
/// developer switches it off in the config or by telling doppel in the
/// chat, and nothing a model writes switches it on).
#[must_use]
pub fn research_web(clicked: bool, cfg: &DoppelConfig) -> bool {
    clicked || cfg.research_web
}

/// Build the headless command for `kind`. `None` for [`AgentKind::Shell`].
///
/// `scratch` is a raum-owned directory (a per-run dir under the project's
/// doppel state) used for the schema / last-message files and as a scout's
/// working directory.
pub fn headless_spec(
    kind: AgentKind,
    mode: HeadlessMode<'_>,
    model: Option<&ModelOverride>,
    system_prompt: &str,
    prompt: &str,
    project_root: &Path,
    scratch: &Path,
) -> Option<HeadlessSpec> {
    Some(harness_for(kind)?.spec(&RunRequest {
        mode,
        model,
        system_prompt,
        prompt,
        project_root,
        scratch,
    }))
}

/// What one headless run consumed, as the harness itself reported it.
/// Tokens are always known; cost when the harness prices its own run
/// (Claude Code and OpenCode do), otherwise from [`RunUsage::priced`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RunUsage {
    /// Uncached prompt tokens.
    pub input_tokens: u64,
    /// Prompt tokens served from or written to the provider's cache.
    pub cached_tokens: u64,
    /// The part of `cached_tokens` written to the cache (billed above an
    /// input token on some providers); the rest were read from it.
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}

impl RunUsage {
    /// Read usage out of a finished run's stdout.
    pub fn parse(kind: AgentKind, stdout: &str) -> Self {
        harness_for(kind)
            .map(|h| h.usage(stdout))
            .unwrap_or_default()
    }

    /// With a cost on every harness: what the harness reported, otherwise
    /// the run's tokens at `model`'s API prices — the way the usage readout
    /// prices a call it was not told the cost of, so doppel's dollars and
    /// the readout's plan calibration are the same unit. Stays `None` when
    /// the model is unknown or has no price.
    #[must_use]
    pub fn priced(mut self, model: Option<&str>, prices: &PriceTable) -> Self {
        if self.cost_usd.is_none()
            && let Some(model) = model.map(str::trim).filter(|m| !m.is_empty())
            && let Some(price) = prices.lookup(model)
        {
            let write = self.cache_write_tokens.min(self.cached_tokens);
            self.cost_usd = Some(price.cost(&Usage {
                timestamp_ms: 0,
                model: None,
                input_tokens: self.input_tokens,
                output_tokens: self.output_tokens,
                cache_read_tokens: self.cached_tokens - write,
                cache_write_tokens: write,
                cache_write_1h_tokens: 0,
                cost_usd: None,
                dedupe_key: None,
            }));
        }
        self
    }

    pub fn total_tokens(&self) -> u64 {
        self.input_tokens + self.cached_tokens + self.output_tokens
    }

    /// What raum prices a run at when its harness reported no cost: its
    /// tokens at the API prices of the model it ran ([`pricing_model`]),
    /// through [`Self::priced`], the one way a run is priced. `None` when the
    /// harness reported its cost (that is the run's cost), or the model is
    /// unknown or has no price.
    #[must_use]
    pub fn estimate(&self, kind: AgentKind, model: &str, prices: &PriceTable) -> Option<f64> {
        if self.cost_usd.is_some() {
            return None;
        }
        self.priced(pricing_model(kind, model).as_deref(), prices)
            .cost_usd
    }
}

/// The model a run is priced at: the one it was given, else the default in
/// the user's own config of the harness ([`HeadlessHarness::own_model`]),
/// else the one the user's own sessions on it ran last.
///
/// [`HeadlessHarness::own_model`]: super::harness::HeadlessHarness::own_model
pub fn pricing_model(kind: AgentKind, given: &str) -> Option<String> {
    Some(given.trim())
        .filter(|m| !m.is_empty())
        .map(str::to_string)
        .or_else(|| harness_for(kind)?.own_model())
        .or_else(|| crate::usage::latest_model(kind))
}

/// How much of the user's plan is used, as a fraction (0.29 = 29 %), as the
/// run reported it. `None` when it reported none — an API-key login, or a
/// harness that does not report plan use.
pub fn plan_utilization(kind: AgentKind, stdout: &str) -> Option<f64> {
    harness_for(kind)?.plan_utilization(stdout)
}

/// What a triage or scout run produced.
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
        let harness = harness_for(kind).ok_or_else(|| "shell is not a harness".to_string())?;
        Ok(Self {
            ops: harness.ops(stdout, last_message)?,
            usage: harness.usage(stdout),
        })
    }
}

/// Prose answer of a [`HeadlessMode::Research`] run, plus its usage.
pub fn parse_research(
    kind: AgentKind,
    stdout: &str,
    last_message: Option<&str>,
) -> Result<(String, RunUsage), String> {
    let harness = harness_for(kind).ok_or_else(|| "shell is not a harness".to_string())?;
    let text = harness.prose(stdout, last_message)?;
    let text = text.trim();
    if text.is_empty() {
        return Err("the research agent returned nothing".to_string());
    }
    Ok((text.to_string(), harness.usage(stdout)))
}

/// The JSON object a run with its own schema answered (a duty step's),
/// plus its usage. The caller checks every field of it.
pub fn parse_answer(
    kind: AgentKind,
    stdout: &str,
    last_message: Option<&str>,
) -> Result<(serde_json::Value, RunUsage), String> {
    let harness = harness_for(kind).ok_or_else(|| "shell is not a harness".to_string())?;
    Ok((harness.answer(stdout, last_message)?, harness.usage(stdout)))
}

/// How a harness process ended, for the user: `exited with 1`, or, for a
/// process the system killed (SIGKILL, or the 137 a shell reports for it:
/// memory pressure, or macOS refusing a binary whose code signature is
/// invalid), why it has no output.
pub fn describe_exit(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(137), _) | (_, Some(9)) => "was killed by the system (SIGKILL)".to_string(),
        (Some(code), _) => format!("exited with {code}"),
        (None, Some(signal)) => format!("was ended by signal {signal}"),
        (None, None) => "ended".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_prices_cached_tokens_as_cache_reads() {
        let prices = crate::usage::PriceTable::with_overrides(
            &[(
                "cheap-model".to_string(),
                crate::usage::ModelPrice {
                    input: 2.0,
                    output: 10.0,
                    cache_read: Some(0.5),
                    cache_write: None,
                    cache_write_1h: None,
                },
            )]
            .into_iter()
            .collect(),
        );
        let usage = RunUsage {
            input_tokens: 1_000_000,
            cached_tokens: 2_000_000,
            cache_write_tokens: 0,
            output_tokens: 100_000,
            cost_usd: None,
        };
        // 1 M input at $2, 2 M cache reads at $0.50, 0.1 M output at $10.
        let estimate = usage
            .estimate(AgentKind::Codex, "cheap-model", &prices)
            .unwrap();
        assert!((estimate - 4.0).abs() < 1e-9, "{estimate}");
        // The same as pricing the run: there is one way.
        assert_eq!(
            Some(estimate),
            usage.priced(Some("cheap-model"), &prices).cost_usd
        );
        // A built-in price answers for a model without an override.
        assert!(
            usage
                .estimate(
                    AgentKind::Codex,
                    "claude-sonnet-5-5",
                    &crate::usage::PriceTable::builtin()
                )
                .is_some_and(|usd| usd > 0.0)
        );
    }

    #[test]
    fn estimate_is_none_when_cost_was_reported_or_the_model_has_no_price() {
        let prices = crate::usage::PriceTable::builtin();
        let reported = RunUsage {
            input_tokens: 1_000,
            cost_usd: Some(0.01),
            ..RunUsage::default()
        };
        assert_eq!(
            reported.estimate(AgentKind::OpenCode, "claude-sonnet-5-5", &prices),
            None
        );
        let unpriced = RunUsage {
            input_tokens: 1_000,
            ..RunUsage::default()
        };
        assert_eq!(
            unpriced.estimate(AgentKind::OpenCode, "no-such-model-anywhere", &prices),
            None
        );
        // Given no model, the run is priced at the one the user's own
        // sessions ran last; with none known it stays unpriced.
        assert_eq!(unpriced.estimate(AgentKind::OpenCode, "", &prices), None);
        crate::usage::publish_latest_model(
            AgentKind::OpenCode,
            Some("claude-sonnet-5-5".to_string()),
        );
        let fallback = unpriced.estimate(AgentKind::OpenCode, " ", &prices);
        crate::usage::publish_latest_model(AgentKind::OpenCode, None);
        assert!(fallback.is_some_and(|usd| usd > 0.0), "{fallback:?}");
    }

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
        // `--tools` covers built-in tools only; MCP servers stay out.
        assert!(s.args.contains(&"--strict-mcp-config".to_string()));
        assert!(!s.args.contains(&"--mcp-config".to_string()));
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
        // Read-only through raum's permission profile, never `--sandbox`
        // (which would make Codex drop the profile).
        assert!(has_pair(&s.args, "-c", "default_permissions=\"raum_read\""));
        assert!(!s.args.iter().any(|a| a == "--sandbox"));
        assert!(s.args.contains(&"--ephemeral".to_string()));
        // What the sandbox does not cover is off.
        assert!(has_pair(&s.args, "-c", "features.apps=false"));
        assert!(has_pair(&s.args, "-c", "features.plugins=false"));
        assert!(!s.args.iter().any(|a| a.contains("dangerously")));
        assert!(!s.args.iter().any(|a| a.contains("workspace-write")));
        // A look still has its (sandboxed) shell to read the repository.
        assert!(!has_pair(&s.args, "-c", "features.shell_tool=false"));
        assert!(has_pair(&s.args, "--model", "gpt-6-luna"));
        assert!(has_pair(&s.args, "-c", "model_reasoning_effort=\"medium\""));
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
        assert!(s.reads_repo);
    }

    #[test]
    fn opencode_reads_the_repo_on_its_own_agent_with_the_harness_default_model() {
        let s = spec(
            AgentKind::OpenCode,
            default_observer_model(AgentKind::OpenCode).as_ref(),
        );
        assert_eq!(s.cwd, PathBuf::from("/repo"));
        assert!(s.reads_repo);
        assert!(has_pair(&s.args, "--agent", "raum-doppel"));
        assert!(!s.args.contains(&"--model".to_string()));
        let stdin = s.stdin.as_deref().unwrap();
        assert!(stdin.starts_with("PROMPT") && stdin.contains("JSON Schema"));

        let pinned = ModelOverride {
            model: "anthropic/claude-haiku-5-5".into(),
            effort: Some("low".into()),
        };
        let s = spec(AgentKind::OpenCode, Some(&pinned));
        assert!(has_pair(&s.args, "--model", "anthropic/claude-haiku-5-5"));
        assert!(has_pair(&s.args, "--variant", "low"));
    }

    #[test]
    fn shell_has_no_observer() {
        assert!(
            headless_spec(
                AgentKind::Shell,
                HeadlessMode::Research { web: true },
                None,
                "",
                "",
                Path::new("/"),
                Path::new("/")
            )
            .is_none()
        );
        assert!(default_observer_model(AgentKind::Shell).is_none());
        assert!(HeadlessOutput::parse(AgentKind::Shell, "", None).is_err());
    }

    fn research(kind: AgentKind, model: Option<&ModelOverride>) -> HeadlessSpec {
        headless_spec(
            kind,
            HeadlessMode::Research { web: true },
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
        assert!(has_pair(&x.args, "-c", "default_permissions=\"raum_read\""));
        assert!(!x.args.contains(&"--output-schema".to_string()));
        assert!(x.files.is_empty());
        assert_eq!(
            x.last_message_file,
            Some(PathBuf::from("/state/doppel/p/research-last-message.txt"))
        );

        let o = research(AgentKind::OpenCode, None);
        assert_eq!(o.cwd, PathBuf::from("/repo"));
        assert!(o.reads_repo);
        assert_eq!(o.stdin.as_deref(), Some("SYS\n\nQUESTION"));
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
        assert!(has_pair(&x.args, "-c", "default_permissions=\"raum_read\""));
        assert!(x.args.contains(&"--output-schema".to_string()));
        assert_eq!(x.cwd, PathBuf::from("/state/doppel/p"));
        // Even a read-only shell could read the disk: a Codex scout has none.
        assert!(has_pair(&x.args, "-c", "features.shell_tool=false"));
        assert!(!x.reads_repo);

        let o = scout(AgentKind::OpenCode);
        assert_eq!(o.cwd, PathBuf::from("/state/doppel/p"));
        assert!(!o.reads_repo);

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
    fn an_answer_of_its_own_shape_is_read_on_every_harness() {
        let want = serde_json::json!({"decision": "wait", "summary": "s"});
        // Claude Code: `structured_output`, else the result text.
        let claude = r#"{"is_error":false,"result":"","total_cost_usd":0.001,
            "structured_output":{"decision":"wait","summary":"s"}}"#;
        let (answer, usage) = parse_answer(AgentKind::ClaudeCode, claude, None).unwrap();
        assert_eq!((answer, usage.cost_usd), (want.clone(), Some(0.001)));
        let text =
            r#"{"is_error":false,"result":"Here:\n{\"decision\":\"wait\",\"summary\":\"s\"}"}"#;
        assert_eq!(
            parse_answer(AgentKind::ClaudeCode, text, None).unwrap().0,
            want
        );
        let failed = r#"{"is_error":true,"result":"Credit balance is too low"}"#;
        assert!(parse_answer(AgentKind::ClaudeCode, failed, None).is_err());
        // Codex: the last-message file.
        let last = r#"{"decision":"wait","summary":"s"}"#;
        assert_eq!(
            parse_answer(AgentKind::Codex, "noise", Some(last))
                .unwrap()
                .0,
            want
        );
        assert!(parse_answer(AgentKind::Codex, "noise", None).is_err());
        // OpenCode: its text parts.
        let opencode = concat!(
            r#"{"type":"text","part":{"type":"text","text":"{\"decision\":\"wait\","}}"#,
            "\n",
            r#"{"type":"text","part":{"type":"text","text":"\"summary\":\"s\"}"}}"#,
            "\n",
        );
        assert_eq!(
            parse_answer(AgentKind::OpenCode, opencode, None).unwrap().0,
            want
        );
        assert!(parse_answer(AgentKind::Shell, "", None).is_err());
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
    fn a_run_without_a_reported_cost_is_priced_at_api_prices() {
        let prices = PriceTable::builtin();
        let price = prices.lookup("claude-haiku-5-5").unwrap();
        let usage = RunUsage {
            input_tokens: 1_000,
            cached_tokens: 10_000,
            cache_write_tokens: 2_000,
            output_tokens: 500,
            cost_usd: None,
        };
        let expected = (1_000.0 * price.input
            + 500.0 * price.output
            + 8_000.0 * price.cache_read_rate()
            + 2_000.0 * price.cache_write_rate())
            / 1e6;
        let priced = usage.priced(Some("claude-haiku-5-5"), &prices);
        assert!((priced.cost_usd.unwrap() - expected).abs() < 1e-12);
        // What the harness reported stays.
        let reported = RunUsage {
            cost_usd: Some(0.5),
            ..usage
        };
        assert_eq!(
            reported.priced(Some("claude-haiku-5-5"), &prices).cost_usd,
            Some(0.5)
        );
        // No model, or one without a price: still unknown.
        assert_eq!(usage.priced(None, &prices).cost_usd, None);
        assert_eq!(usage.priced(Some(" "), &prices).cost_usd, None);
        assert_eq!(usage.priced(Some("no-such-model"), &prices).cost_usd, None);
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
                cache_write_tokens: 5556,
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
        assert_eq!(usage.cache_write_tokens, 50);
        assert!((usage.cost_usd.unwrap() - 0.003).abs() < 1e-9);

        assert_eq!(
            RunUsage::parse(AgentKind::ClaudeCode, "not json"),
            RunUsage::default()
        );
        assert_eq!(
            RunUsage::parse(AgentKind::Shell, claude),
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
    fn a_killed_harness_says_so() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::ExitStatus;
        // Raw wait statuses: a signal in the low bits, a code shifted by 8.
        let killed = "was killed by the system (SIGKILL)";
        assert_eq!(describe_exit(ExitStatus::from_raw(9)), killed);
        assert_eq!(describe_exit(ExitStatus::from_raw(137 << 8)), killed);
        assert_eq!(describe_exit(ExitStatus::from_raw(1 << 8)), "exited with 1");
        assert_eq!(
            describe_exit(ExitStatus::from_raw(15)),
            "was ended by signal 15"
        );
    }
}
