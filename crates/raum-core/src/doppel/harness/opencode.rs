//! OpenCode: `opencode run`, prompt on stdin, JSON events, on a raum-owned
//! agent ([`InlineAgent`]): everything denied, then exactly the reading
//! (and, online, web) tools the run needs. OpenCode's built-in `plan` agent
//! is not read-only — see [`crate::harness::opencode_agent`].

use serde_json::Value;

use super::{
    Capabilities, HeadlessHarness, ModelTier, ReadOnly, RunRequest, extract_ops, json_lines,
    schema_contract,
};
use crate::agent::AgentKind;
use crate::doppel::headless::{HeadlessSpec, RunUsage};
use crate::doppel::model::DoppelOps;
use crate::harness::ModelOverride;
use crate::harness::opencode_agent::InlineAgent;

/// The agent every Doppel run on OpenCode uses.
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
            // `OPENCODE_DB=:memory:`.
            ephemeral: true,
            reports_plan_use: false,
            reports_cost: true,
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
            reads_repo: !run.scout(),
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

    /// None: a fix session is an ordinary pane started with flags only, and
    /// OpenCode takes permissions from config, so it runs under the user's
    /// own `opencode.json`.
    fn fix_flags(&self, _own: Option<&str>, _git_dir: Option<&str>) -> Option<String> {
        None
    }
}

/// The run's [`AGENT`]: reading tools unless it is a scout, the web when it
/// is online, nothing else.
fn agent(run: &RunRequest<'_>, system_prompt: Option<&str>) -> InlineAgent {
    let mut tools: Vec<&str> = Vec::new();
    if !run.scout() {
        tools.extend(["read", "grep", "glob", "list"]);
    }
    if run.online() {
        tools.extend(["webfetch", "websearch"]);
    }
    let agent = InlineAgent::new(AGENT, "raum Doppel: unattended and read-only", &tools);
    match system_prompt {
        Some(prompt) => agent.with_prompt(prompt),
        None => agent,
    }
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

    fn agent_permission(spec: &HeadlessSpec) -> Vec<(String, String)> {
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
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
            .collect()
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

    fn allowed(spec: &HeadlessSpec) -> Vec<String> {
        let rules = agent_permission(spec);
        assert_eq!(
            rules.first().map(|(k, v)| (k.as_str(), v.as_str())),
            Some(("*", "deny")),
            "deny-all first: OpenCode rules are last-match-wins"
        );
        rules
            .into_iter()
            .skip(1)
            .inspect(|(_, action)| assert_eq!(action, "allow"))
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

        let research = spec(HeadlessMode::Research);
        assert_eq!(
            allowed(&research),
            ["read", "grep", "glob", "list", "webfetch", "websearch"]
        );
        for s in [&look, &scout, &research] {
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

    #[test]
    fn runs_leave_nothing_behind_and_skip_plugins_and_sharing() {
        let s = spec(HeadlessMode::Research);
        let env = |key: &str| {
            s.env
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(env("OPENCODE_DB"), Some(":memory:"));
        assert_eq!(env("OPENCODE_PURE"), Some("1"));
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

        let research = spec(HeadlessMode::Research);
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
}
