//! Codex: `codex exec -`, prompt on stdin, JSONL events, final message in a
//! file.

use std::path::PathBuf;

use serde_json::Value;

use super::{
    Capabilities, GateRun, HeadlessHarness, ModelTier, ReadOnly, RunRequest, extract_ops, has_flag,
    json_lines,
};
use crate::agent::AgentKind;
use crate::config::GateRole;
use crate::doppel::headless::{HeadlessSpec, RunUsage};
use crate::doppel::model::DoppelOps;
use crate::harness::ModelOverride;
use crate::harness::launch::shell_single_quote;

#[derive(Debug, Clone, Copy)]
pub struct Codex;

impl HeadlessHarness for Codex {
    fn kind(&self) -> AgentKind {
        AgentKind::Codex
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            structured_output: true,
            // `--search`: the native web tool searches and opens pages.
            web_search: true,
            web_fetch: true,
            read_only: ReadOnly::Sandbox,
            reads_repo: true,
            // The read-only sandbox stops writes and the network, not reads:
            // a look's shell can `cat .env`.
            denies_secret_paths: false,
            ephemeral: true,
            // `exec --json` reports tokens only; plan windows and prices
            // come from the usage readout.
            reports_plan_use: false,
            reports_cost: false,
        }
    }

    /// Reasoning `medium`, not `low`: at `low` the cheap model sometimes
    /// answers an empty ops list at once — a look that ignores an admitted
    /// loose end, a scout that never searches. `medium` costs about 1.7× the
    /// tokens, still a fraction of a cent per run.
    fn default_model(&self, tier: ModelTier) -> Option<ModelOverride> {
        match tier {
            ModelTier::Cheap => Some(ModelOverride {
                model: "gpt-6-luna".to_string(),
                effort: Some("medium".to_string()),
            }),
            ModelTier::Strong => None,
        }
    }

    /// Read-only: the `read-only` sandbox for shell commands and patches.
    /// What the sandbox does not cover is switched off for the run:
    /// connectors (`apps`), plugins and the user's MCP servers. A scout also
    /// loses the shell, so it cannot read the disk at all; a digest loses
    /// the shell and the image viewer (which opens any path it is given)
    /// and is not online either, so it has nothing left to read with.
    fn spec(&self, run: &RunRequest<'_>) -> HeadlessSpec {
        let schema = run.schema();
        let schema_file = run.scratch.join("observer-schema.json");
        let out_file = run.scratch.join(if run.research() {
            "research-last-message.txt"
        } else {
            "observer-last-message.json"
        });
        let mut args: Vec<String> = Vec::new();
        if run.online() {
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
        // `-c features.*` rather than `--disable`: an unknown name is
        // ignored instead of failing the run on another Codex version.
        let mut off = vec!["apps", "plugins"];
        if !run.reads_project() {
            off.push("shell_tool");
        }
        if run.digest() {
            off.push("view_image");
        }
        for feature in off {
            args.extend(["-c".to_string(), format!("features.{feature}=false")]);
        }
        for server in mcp_servers(&read_config()) {
            args.extend([
                "-c".to_string(),
                format!("mcp_servers.{server}.enabled=false"),
            ]);
        }
        if schema.is_some() {
            args.extend([
                "--output-schema".to_string(),
                schema_file.to_string_lossy().into_owned(),
            ]);
        }
        let model = run.model_id();
        if let Some(m) = &model {
            args.extend(["--model".to_string(), m.clone()]);
        }
        if let Some(e) = run.effort() {
            args.extend(["-c".to_string(), format!("model_reasoning_effort=\"{e}\"")]);
        }
        // `-` = read the prompt from stdin.
        args.push("-".into());
        HeadlessSpec {
            program: "codex",
            args,
            stdin: Some(format!("{}\n\n{}", run.system_prompt, run.prompt)),
            cwd: run.workdir().to_path_buf(),
            env: Vec::new(),
            files: schema
                .map(|text| vec![(schema_file, text)])
                .unwrap_or_default(),
            last_message_file: Some(out_file),
            reads_repo: run.reads_project(),
            model: model.unwrap_or_default(),
        }
    }

    /// Every `turn.completed` carries that turn's usage; cached input is a
    /// subset of input.
    fn usage(&self, stdout: &str) -> RunUsage {
        let n = |v: &Value, key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
        json_lines(stdout)
            .filter(|e| e.get("type").and_then(Value::as_str) == Some("turn.completed"))
            .filter_map(|e| e.get("usage").cloned())
            .fold(RunUsage::default(), |mut acc, usage| {
                let cached = n(&usage, "cached_input_tokens");
                acc.input_tokens += n(&usage, "input_tokens").saturating_sub(cached);
                acc.cached_tokens += cached + n(&usage, "cache_write_input_tokens");
                acc.output_tokens += n(&usage, "output_tokens");
                acc
            })
    }

    fn ops(&self, stdout: &str, last_message: Option<&str>) -> Result<DoppelOps, String> {
        last_message
            .and_then(extract_ops)
            .or_else(|| extract_ops(&agent_text(stdout)))
            .ok_or_else(|| "codex returned no ops object".to_string())
    }

    fn prose(&self, stdout: &str, last_message: Option<&str>) -> Result<String, String> {
        Ok(
            match last_message.map(str::trim).filter(|m| !m.is_empty()) {
                Some(message) => message.to_string(),
                None => agent_text(stdout),
            },
        )
    }

    /// The review gate's ship role: the workspace-write sandbox, asking
    /// before anything outside it.
    fn fix_flags(&self, own: Option<&str>, git_dir: Option<&str>) -> Option<String> {
        let posture = [
            "--sandbox",
            "-s",
            "--ask-for-approval",
            "-a",
            "--full-auto",
            "--dangerously-bypass-approvals-and-sandbox",
            "--yolo",
        ];
        if has_flag(own, &posture) {
            return None;
        }
        let mut flags = vec!["--sandbox workspace-write --ask-for-approval on-request".to_string()];
        // A worktree's commits land in the main repository's git dir, outside
        // the sandbox; pushing and opening the pull request need the network.
        if let Some(dir) = git_dir.filter(|d| !d.trim().is_empty()) {
            flags.push(format!("--add-dir {}", shell_single_quote(dir)));
        }
        flags.push("-c sandbox_workspace_write.network_access=true".to_string());
        Some(flags.join(" "))
    }

    /// Ship: a linked worktree's git dir is outside the checkout, so without
    /// `--add-dir` the sandbox could edit but never commit; pushing needs
    /// the network.
    fn gate_flags(&self, role: GateRole) -> &'static str {
        match role {
            GateRole::Ship => {
                "--sandbox workspace-write --add-dir {git-dir} \
                 -c sandbox_workspace_write.network_access=true"
            }
            GateRole::Review => "--sandbox read-only",
        }
    }

    /// `codex exec <flags> '<prompt + contract>'`
    fn gate_command(&self, run: &GateRun<'_>) -> String {
        format!(
            "codex exec{} {}",
            run.flags_for(self),
            run.prompt_with_contract()
        )
    }
}

/// The agent messages of `codex exec --json` output, newest last.
fn agent_text(stdout: &str) -> String {
    json_lines(stdout)
        .filter_map(|e| {
            let item = e.get("item")?;
            (item.get("type")?.as_str()? == "agent_message")
                .then(|| item.get("text")?.as_str().map(str::to_string))?
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The user's Codex config (`$CODEX_HOME/config.toml`), or empty.
fn read_config() -> String {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex")));
    home.and_then(|h| std::fs::read_to_string(h.join("config.toml")).ok())
        .unwrap_or_default()
}

/// Names of the MCP servers a Codex config defines. Codex itself only
/// accepts `[A-Za-z0-9_-]` names, so each is safe in a dotted `-c` path.
fn mcp_servers(config: &str) -> Vec<String> {
    let Ok(table) = config.parse::<toml::Table>() else {
        return Vec::new();
    };
    table
        .get("mcp_servers")
        .and_then(toml::Value::as_table)
        .map(|servers| {
            servers
                .keys()
                .filter(|name| {
                    !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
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

    /// A digest is a scout without the web: no shell (even a read-only one
    /// reads the disk), no image viewer, no `--search`, an empty directory.
    #[test]
    fn a_digest_has_no_shell_no_web_and_no_image_viewer() {
        let schema = ops_schema();
        let s = Codex.spec(&RunRequest {
            mode: HeadlessMode::Digest { schema: &schema },
            model: None,
            system_prompt: "SYS",
            prompt: "EVIDENCE",
            project_root: Path::new("/repo"),
            scratch: Path::new("/state/doppel/p/runs/1"),
        });
        assert_eq!(s.args[0], "exec");
        assert!(!s.args.contains(&"--search".to_string()));
        assert!(has_pair(&s.args, "--sandbox", "read-only"));
        for off in ["shell_tool", "view_image", "apps", "plugins"] {
            assert!(
                has_pair(&s.args, "-c", &format!("features.{off}=false")),
                "{off}"
            );
        }
        assert!(s.args.contains(&"--output-schema".to_string()));
        assert_eq!(s.cwd, Path::new("/state/doppel/p/runs/1"));
        assert!(!s.reads_repo);

        // A look keeps its sandboxed shell and the image viewer.
        let look = Codex.spec(&RunRequest {
            mode: HeadlessMode::Triage { schema: &schema },
            model: None,
            system_prompt: "SYS",
            prompt: "P",
            project_root: Path::new("/repo"),
            scratch: Path::new("/s"),
        });
        assert!(!has_pair(&look.args, "-c", "features.shell_tool=false"));
        assert!(!has_pair(&look.args, "-c", "features.view_image=false"));
    }

    #[test]
    fn mcp_servers_are_read_from_the_config_and_odd_names_dropped() {
        let config = r#"
model = "x"
[mcp_servers.node_repl]
command = "/bin/node_repl"
[mcp_servers.node_repl.env]
A = "1"
[mcp_servers.github-api]
url = "https://example.invalid"
[mcp_servers."we.ird"]
command = "x"
"#;
        let mut names = mcp_servers(config);
        names.sort();
        assert_eq!(names, ["github-api", "node_repl"]);
        assert!(mcp_servers("not = [toml").is_empty());
        assert!(mcp_servers("").is_empty());
    }
}
