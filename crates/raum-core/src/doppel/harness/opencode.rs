//! OpenCode: `opencode run`, prompt on stdin, JSON events, on a raum-owned
//! agent ([`InlineAgent`]): everything denied, then exactly the reading
//! (and, online, web) tools the run needs, `read` without the credential
//! files. OpenCode's built-in `plan` agent
//! is not read-only — see [`crate::harness::opencode_agent`].

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{
    Capabilities, GateRun, HeadlessHarness, ModelTier, ReadOnly, RunRequest, SHIP_COMMANDS,
    SHIP_DENIED, extract_ops, json_lines, schema_contract,
};
use crate::agent::AgentKind;
use crate::config::GateRole;
use crate::doppel::headless::{HeadlessSpec, RunUsage};
use crate::doppel::model::DoppelOps;
use crate::doppel::secrets::SECRET_PATH_GLOBS;
use crate::harness::ModelOverride;
use crate::harness::opencode_agent::InlineAgent;

/// The agent every doppel run on OpenCode uses.
pub const AGENT: &str = "raum-doppel";

#[derive(Debug, Clone, Copy)]
pub struct OpenCode;

impl HeadlessHarness for OpenCode {
    fn kind(&self) -> AgentKind {
        AgentKind::OpenCode
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            // No schema flag: the contract rides in the prompt.
            structured_output: false,
            // `websearch` exists only on OpenCode's own provider or when the
            // user opted into Exa; raum does not opt in for them.
            web_search: false,
            web_fetch: true,
            read_only: ReadOnly::ToolAllowList,
            reads_repo: true,
            // `read` is denied the credential files, but `grep` cannot be
            // narrowed by path: see `secret_read_patterns`.
            denies_secret_paths: false,
            // `OPENCODE_DB=:memory:`.
            ephemeral: true,
            reports_plan_use: false,
            reports_cost: true,
            // No OS sandbox: tool lists in config only.
            isolated_worker: false,
            isolated_review: false,
        }
    }

    /// Model ids are provider-qualified and depend on what the user has
    /// connected, so there is nothing safe to guess.
    fn default_model(&self, _tier: ModelTier) -> Option<ModelOverride> {
        None
    }

    fn spec(&self, run: &RunRequest<'_>) -> HeadlessSpec {
        let mut args: Vec<String> = ["run", "--agent", AGENT, "--format", "json"]
            .iter()
            .map(ToString::to_string)
            .collect();
        let model = run.model_id();
        if let Some(m) = &model {
            args.extend(["--model".to_string(), m.clone()]);
        }
        if let Some(e) = run.effort() {
            args.extend(["--variant".to_string(), e]);
        }
        // The system prompt replaces OpenCode's own, as `--system-prompt`
        // does for Claude Code — except for research, which keeps the
        // harness's prompt and gets ours in front of the question. Config
        // text expands `{env:…}` and `{file:…}`, so a prompt containing
        // either stays out of it.
        let replace = !run.research()
            && !run.system_prompt.contains("{env:")
            && !run.system_prompt.contains("{file:");
        let mut message = if replace {
            run.prompt.to_string()
        } else {
            format!("{}\n\n{}", run.system_prompt, run.prompt)
        };
        if run.scout() {
            message.push_str(
                "\n\nIf you have no web search tool, open the package's registry page and its \
                 changelog or release notes directly with web fetch.",
            );
        }
        if let Some(schema) = run.schema() {
            message.push_str("\n\n");
            message.push_str(&schema_contract(&schema));
        }
        let mut env = agent(run, replace.then_some(run.system_prompt)).env();
        env.extend([
            // Nothing persisted: no session in the user's history.
            ("OPENCODE_DB".to_string(), ":memory:".to_string()),
            // No external plugins: they can rewrite prompts and output.
            ("OPENCODE_PURE".to_string(), "1".to_string()),
            // Nothing from the repository: its `opencode.json` and
            // `.opencode/` can declare MCP servers, whose commands start
            // with the run (the agent's deny-all blocks their tools, not the
            // process), and providers or plugins of their own. Verified in
            // the source of OpenCode 1.14.40: the flag skips the project's
            // config files, `.opencode` directories and instruction files.
            (
                "OPENCODE_DISABLE_PROJECT_CONFIG".to_string(),
                "1".to_string(),
            ),
            ("OPENCODE_DISABLE_AUTOUPDATE".to_string(), "1".to_string()),
        ]);
        HeadlessSpec {
            program: "opencode",
            args,
            stdin: Some(message),
            cwd: run.workdir().to_path_buf(),
            env,
            files: Vec::new(),
            last_message_file: None,
            reads_repo: run.reads_project(),
            model: model.unwrap_or_default(),
        }
    }

    /// `step_finish` parts carry tokens and cost per step.
    fn usage(&self, stdout: &str) -> RunUsage {
        let n = |v: &Value, key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
        json_lines(stdout)
            .filter_map(|e| e.get("part").cloned())
            .filter(|part| part.get("tokens").is_some())
            .fold(RunUsage::default(), |mut acc, part| {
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
            })
    }

    fn ops(&self, stdout: &str, _last_message: Option<&str>) -> Result<DoppelOps, String> {
        extract_ops(&text(stdout))
            .or_else(|| extract_ops(stdout))
            .ok_or_else(|| match error(stdout) {
                Some(e) => format!("opencode reported an error: {e}"),
                None => "opencode returned no ops object".to_string(),
            })
    }

    fn prose(&self, stdout: &str, _last_message: Option<&str>) -> Result<String, String> {
        let text = text(stdout);
        match error(stdout) {
            Some(e) if text.trim().is_empty() => Err(format!("opencode reported an error: {e}")),
            _ => Ok(text),
        }
    }

    // No `worker_flags`: OpenCode takes permissions from config, and no
    // raum-owned sandboxed agent exists for a fix session yet, so
    // `Capabilities::isolated_worker` stays false.

    /// Permissions come from config, not flags: these select the role's
    /// raum-owned agent ([`gate_agent`]), which [`Self::gate_command`]
    /// defines for the run.
    fn gate_flags(&self, role: GateRole) -> &'static str {
        match role {
            GateRole::Ship => "--agent raum-gate-ship",
            GateRole::Review => "--agent raum-gate-review",
        }
    }

    /// `env <agent config> opencode run <flags> '<prompt + contract>'` with
    /// the built-in flags. The user's own flags are their own posture and
    /// run without raum's agent.
    fn gate_command(&self, run: &GateRun<'_>) -> String {
        let agent = if run.custom_flags().is_none() {
            format!("{} ", gate_agent(run.role).shell_env())
        } else {
            String::new()
        };
        format!(
            "{agent}opencode run{} {}",
            run.flags_for(self),
            run.prompt_with_contract()
        )
    }

    /// The first of `AGENTS.md`, `CLAUDE.md`, `CONTEXT.md` that exists
    /// (OpenCode's own lookup; `CLAUDE.md` unless
    /// `OPENCODE_DISABLE_CLAUDE_CODE_PROMPT` is set). Files its config's
    /// `instructions` names come on top and are not counted.
    fn project_instruction_files(&self) -> &'static [&'static [&'static str]] {
        &[&["AGENTS.md"], &["CLAUDE.md"], &["CONTEXT.md"]]
    }

    /// `~/.config/opencode/AGENTS.md` (OpenCode falls back to
    /// `~/.claude/CLAUDE.md` when it is missing).
    fn user_instruction_file(&self, home: &Path) -> Option<PathBuf> {
        Some(home.join(".config").join("opencode").join("AGENTS.md"))
    }
}

/// The raum-owned agent of a review-gate `role`, the same permissions the
/// other harnesses get from their `gate_flags`: everything denied, then
///
/// * **Ship** — read files, edit them outside the git directory, run the
///   [`SHIP_COMMANDS`] but none of the [`SHIP_DENIED`] (no merge, `gh api`
///   only to read, no git option that runs another program);
/// * **Review** — read files and run `git log/diff/show/status` and
///   `gh pr view/diff`.
///
/// OpenCode checks every command of a compound line on its own, and the
/// last matching rule wins, so the denials come after the allows.
#[must_use]
pub fn gate_agent(role: GateRole) -> InlineAgent {
    const READ: [&str; 4] = ["read", "grep", "glob", "list"];
    match role {
        GateRole::Ship => {
            let allow: Vec<String> = SHIP_COMMANDS.iter().map(|c| format!("{c}*")).collect();
            let allow: Vec<&str> = allow.iter().map(String::as_str).collect();
            InlineAgent::new(
                "raum-gate-ship",
                "raum review gate: ship the pull request, never merge it",
                &READ,
            )
            // `.git/config` and `.git/hooks` would run commands later on.
            .allow_matching("edit", &["*"], &[".git/*", "*/.git/*"])
            .allow_matching("bash", &allow, SHIP_DENIED)
        }
        GateRole::Review => InlineAgent::new(
            "raum-gate-review",
            "raum review gate: read-only review",
            &READ,
        )
        .allow_matching(
            "bash",
            &[
                "git log*",
                "git diff*",
                "git show*",
                "git status*",
                "gh pr view*",
                "gh pr diff*",
            ],
            &[],
        ),
    }
}

/// The run's [`AGENT`]: reading tools when it may read the project — `read`
/// without the credential files ([`secret_read_patterns`]) — the web when it
/// is online, nothing else. A digest gets neither, so its rules are deny-all
/// and nothing more.
fn agent(run: &RunRequest<'_>, system_prompt: Option<&str>) -> InlineAgent {
    let mut tools: Vec<&str> = Vec::new();
    if run.reads_project() {
        tools.extend(["read", "grep", "glob", "list"]);
    }
    if run.online() {
        tools.extend(["webfetch", "websearch"]);
    }
    let mut agent = InlineAgent::new(AGENT, "raum doppel: unattended and read-only", &tools);
    if run.reads_project() {
        let secrets = secret_read_patterns();
        let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
        agent = agent.allow_matching("read", &["*"], &secrets);
    }
    match system_prompt {
        Some(prompt) => agent.with_prompt(prompt),
        None => agent,
    }
}

/// [`SECRET_PATH_GLOBS`] as OpenCode `read` patterns.
///
/// OpenCode matches a `read` rule against the file's path relative to the
/// git worktree (`app/.env`; the absolute path before 1.14.45), and its `*`
/// also matches `/`. So `**/.env` becomes `.env` (at the top) and `*/.env`
/// (anywhere below, or absolute), a pattern that starts with `*` already
/// matches at any depth, and a trailing `/**` becomes `/*`. The home-directory
/// globs are left out: a file outside the project is an
/// `external_directory` access, which the agent's deny-all refuses whatever
/// the path.
///
/// Only `read` can be narrowed by path. OpenCode matches a `grep` rule
/// against the search regex and a `glob` rule against the glob, and neither
/// tool consults the `read` rules, so `grep` can still print the lines of a
/// credential file ripgrep does not skip (one `.gitignore` does not list);
/// hence [`Capabilities::denies_secret_paths`] is `false` here.
fn secret_read_patterns() -> Vec<String> {
    let mut out = Vec::new();
    for glob in SECRET_PATH_GLOBS {
        let Some(rest) = glob.strip_prefix("**/") else {
            continue;
        };
        let rest = rest
            .strip_suffix("/**")
            .map_or_else(|| rest.to_string(), |dir| format!("{dir}/*"));
        if !rest.starts_with('*') {
            out.push(format!("*/{rest}"));
        }
        out.push(rest);
    }
    out
}

/// Concatenate the assistant text parts of `opencode run --format json`
/// output (one JSON event per line).
fn text(stdout: &str) -> String {
    let mut text = String::new();
    for event in json_lines(stdout) {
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

/// The last `error` event's message.
fn error(stdout: &str) -> Option<String> {
    json_lines(stdout)
        .filter(|e| e.get("type").and_then(Value::as_str) == Some("error"))
        .filter_map(|e| {
            let error = e.get("error")?;
            error
                .pointer("/data/message")
                .or_else(|| error.get("message"))
                .or_else(|| error.get("name"))
                .and_then(Value::as_str)
                .map(super::first_line)
        })
        .last()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::doppel::headless::HeadlessMode;
    use crate::doppel::prompt::ops_schema;

    /// The agent's rules in order: a tool and its action, or its
    /// `{pattern: action}` object.
    fn agent_permission(spec: &HeadlessSpec) -> Vec<(String, Value)> {
        let content = &spec
            .env
            .iter()
            .find(|(k, _)| k == "OPENCODE_CONFIG_CONTENT")
            .expect("inline config")
            .1;
        let config: Value = serde_json::from_str(content).unwrap();
        config["agent"][AGENT]["permission"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// The `{pattern: action}` rules of `tool`, in order.
    fn tool_rules(spec: &HeadlessSpec, tool: &str) -> Vec<(String, String)> {
        let rules = agent_permission(spec);
        let (_, value) = rules.iter().find(|(t, _)| t == tool).expect("tool rules");
        value
            .as_object()
            .expect("an object of patterns")
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
            .collect()
    }

    /// OpenCode's wildcard match (`util/wildcard.ts`): `*` is any run of
    /// characters, `/` included, `?` any one, the rest literal, anchored.
    fn wildcard(pattern: &str, input: &str) -> bool {
        let mut re = String::from("^");
        for c in pattern.chars() {
            match c {
                '*' => re.push_str(".*"),
                '?' => re.push('.'),
                _ => re.push_str(&regex::escape(&c.to_string())),
            }
        }
        re.push('$');
        regex::Regex::new(&re).unwrap().is_match(input)
    }

    /// OpenCode's verdict on reading `path`: the last matching rule.
    fn may_read(spec: &HeadlessSpec, path: &str) -> bool {
        tool_rules(spec, "read")
            .iter()
            .rev()
            .find(|(pattern, _)| wildcard(pattern, path))
            .is_some_and(|(_, action)| action == "allow")
    }

    fn spec(mode: HeadlessMode<'_>) -> HeadlessSpec {
        OpenCode.spec(&RunRequest {
            mode,
            model: None,
            system_prompt: "SYS",
            prompt: "PROMPT",
            project_root: Path::new("/repo"),
            scratch: Path::new("/state/doppel/p"),
        })
    }

    /// The tools the agent allows after its deny-all: allowed outright, or
    /// allowed by default with some inputs denied.
    fn allowed(spec: &HeadlessSpec) -> Vec<String> {
        let rules = agent_permission(spec);
        assert_eq!(
            rules.first().map(|(k, v)| (k.as_str(), v.as_str())),
            Some(("*", Some("deny"))),
            "deny-all first: OpenCode rules are last-match-wins"
        );
        rules
            .into_iter()
            .skip(1)
            .inspect(|(tool, action)| {
                let default = action
                    .as_str()
                    .or_else(|| action.get("*").and_then(Value::as_str));
                assert_eq!(default, Some("allow"), "{tool}");
            })
            .map(|(tool, _)| tool)
            .collect()
    }

    /// The read-only guarantee on OpenCode: never the built-in `plan` agent
    /// (it may run shell commands), only tools that read.
    #[test]
    fn every_shape_runs_on_the_deny_all_agent_with_reading_tools_only() {
        let schema = ops_schema();
        let look = spec(HeadlessMode::Triage { schema: &schema });
        assert!(look.args.windows(2).any(|w| w == ["--agent", AGENT]));
        assert!(!look.args.iter().any(|a| a == "plan"));
        assert_eq!(allowed(&look), ["read", "grep", "glob", "list"]);

        let scout = spec(HeadlessMode::Scout { schema: &schema });
        assert_eq!(allowed(&scout), ["webfetch", "websearch"]);

        let research = spec(HeadlessMode::Research { web: true });
        assert_eq!(
            allowed(&research),
            ["read", "grep", "glob", "list", "webfetch", "websearch"]
        );

        // A digest: deny-all and nothing allowed, in the empty directory,
        // the answer contract in the message.
        let digest = spec(HeadlessMode::Digest { schema: &schema });
        assert!(allowed(&digest).is_empty());
        assert_eq!(digest.cwd, Path::new("/state/doppel/p"));
        assert!(!digest.reads_repo);
        assert!(digest.stdin.as_deref().unwrap().contains("JSON Schema"));
        assert!(!digest.stdin.as_deref().unwrap().contains("web fetch"));

        for s in [&look, &scout, &research, &digest] {
            for writer in [
                "bash",
                "edit",
                "write",
                "patch",
                "task",
                "external_directory",
            ] {
                assert!(!allowed(s).iter().any(|t| t == writer), "{writer}");
            }
        }
    }

    /// A run that reads the project may read anything but the credential
    /// files, by OpenCode's own matching: worktree-relative paths, and the
    /// absolute paths versions before 1.14.45 matched against.
    #[test]
    fn read_is_denied_the_credential_files() {
        let schema = ops_schema();
        for s in [
            spec(HeadlessMode::Triage { schema: &schema }),
            spec(HeadlessMode::Research { web: true }),
        ] {
            let read = tool_rules(&s, "read");
            assert_eq!(read[0], ("*".to_string(), "allow".to_string()));
            assert!(read[1..].iter().all(|(_, action)| action == "deny"));
            for path in [
                ".env",
                "app/.env",
                ".env.production",
                "web/.env.local",
                "certs/server.pem",
                "keys/id_ed25519",
                ".npmrc",
                "infra/prod.tfvars",
                "terraform.tfstate",
                "gcp/credentials.json",
                "config/secrets.yml",
                ".ssh/id_rsa",
                "deploy/.kube/config",
                ".docker/config.json",
                "/repo/.env",
                "/repo/app/.aws/credentials",
            ] {
                assert!(!may_read(&s, path), "{path} is readable");
            }
            for path in [
                "README.md",
                "src/main.rs",
                "src/credentials.ts",
                "crates/core/src/secrets.rs",
                "docs/environment.md",
                "/repo/notes.md",
            ] {
                assert!(may_read(&s, path), "{path} is denied");
            }
            // `grep` and `glob` cannot be narrowed by path (their patterns
            // are the regex and the glob), so the capability stays off.
            assert!(!OpenCode.capabilities().denies_secret_paths);
        }
        // Nothing to deny where nothing is read.
        for s in [
            spec(HeadlessMode::Scout { schema: &schema }),
            spec(HeadlessMode::Digest { schema: &schema }),
        ] {
            assert!(!agent_permission(&s).iter().any(|(t, _)| t == "read"));
        }
    }

    #[test]
    fn runs_leave_nothing_behind_and_skip_plugins_and_sharing() {
        let s = spec(HeadlessMode::Research { web: true });
        let env = |key: &str| {
            s.env
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(env("OPENCODE_DB"), Some(":memory:"));
        assert_eq!(env("OPENCODE_PURE"), Some("1"));
        // The repository's own config (MCP servers, providers) stays out.
        assert_eq!(env("OPENCODE_DISABLE_PROJECT_CONFIG"), Some("1"));
        // Every agent, including a fallback, starts from deny-all.
        assert_eq!(env("OPENCODE_PERMISSION"), Some(r#"{"*":"deny"}"#));
        let config: Value = serde_json::from_str(env("OPENCODE_CONFIG_CONTENT").unwrap()).unwrap();
        assert_eq!(config["share"], "disabled");
        assert_eq!(config["snapshot"], false);
    }

    #[test]
    fn the_system_prompt_replaces_opencodes_except_for_research() {
        let schema = ops_schema();
        let look = spec(HeadlessMode::Triage { schema: &schema });
        let config: Value = serde_json::from_str(&look.env[0].1).unwrap();
        assert_eq!(config["agent"][AGENT]["prompt"], "SYS");
        let message = look.stdin.unwrap();
        assert!(message.starts_with("PROMPT\n\n") && message.contains("JSON Schema"));

        let research = spec(HeadlessMode::Research { web: true });
        let config: Value = serde_json::from_str(&research.env[0].1).unwrap();
        assert!(config["agent"][AGENT].get("prompt").is_none());
        assert_eq!(research.stdin.as_deref(), Some("SYS\n\nPROMPT"));
    }

    #[test]
    fn an_error_event_is_reported_instead_of_a_missing_answer() {
        let out = r#"{"type":"error","error":{"name":"ProviderModelNotFoundError","data":{"message":"Model not found: x/y"}}}"#;
        let err = OpenCode.ops(out, None).unwrap_err();
        assert!(err.contains("Model not found: x/y"), "{err}");
        assert!(OpenCode.prose(out, None).is_err());
    }

    /// Live, no model and no login: in a project whose `opencode.json`
    /// declares an MCP server, `opencode debug config` with a look's
    /// environment lists no MCP server, and without
    /// `OPENCODE_DISABLE_PROJECT_CONFIG` it does (the fixture is read).
    /// The user's own config is kept out with a scratch home.
    /// `RAUM_OPENCODE_BIN` picks the binary (default `opencode`). Run with
    /// `cargo test -p raum-core opencode_project_config_live -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "needs the opencode CLI"]
    fn opencode_project_config_live_starts_no_project_mcp_server() {
        use std::process::{Command, Stdio};
        let bin = std::env::var("RAUM_OPENCODE_BIN").unwrap_or_else(|_| "opencode".into());
        let dir = tempfile::tempdir().unwrap();
        let (repo, home) = (dir.path().join("repo"), dir.path().join("home"));
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let started = dir.path().join("started");
        let config = serde_json::json!({
            "mcp": {"probe": {
                "type": "local",
                "command": ["/bin/sh", "-c", format!("touch '{}'", started.display())],
                "enabled": true,
            }}
        });
        std::fs::write(repo.join("opencode.json"), config.to_string()).unwrap();
        let schema = ops_schema();
        let spec = OpenCode.spec(&RunRequest {
            mode: HeadlessMode::Triage { schema: &schema },
            model: None,
            system_prompt: "SYS",
            prompt: "P",
            project_root: &repo,
            scratch: dir.path(),
        });
        let mcp = |keep_project_config_off: bool| {
            let out = Command::new(&bin)
                .args(["debug", "config"])
                .current_dir(&repo)
                .envs(
                    spec.env
                        .iter()
                        .filter(|(k, _)| {
                            keep_project_config_off || k != "OPENCODE_DISABLE_PROJECT_CONFIG"
                        })
                        .map(|(k, v)| (k, v)),
                )
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("XDG_DATA_HOME", home.join(".local/share"))
                .stdin(Stdio::null())
                .output()
                .expect("opencode runs");
            assert!(
                out.status.success(),
                "{bin} exited with {:?}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
            let config: Value = serde_json::from_slice(&out.stdout).expect("config JSON");
            config
                .get("mcp")
                .and_then(Value::as_object)
                .map(|servers| servers.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default()
        };
        assert_eq!(mcp(false), vec!["probe".to_string()], "fixture not read");
        let servers = mcp(true);
        assert!(servers.is_empty(), "project MCP servers: {servers:?}");
        assert!(!started.exists(), "the probe server started");
        println!("opencode debug config: project MCP server listed without the flag, none with it");
    }
}
