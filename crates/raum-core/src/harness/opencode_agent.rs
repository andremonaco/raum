//! A raum-owned OpenCode agent for one unattended run.
//!
//! OpenCode takes its permissions from config, never from flags, and none of
//! its built-in agents is safe to run unattended: `plan` may still run any
//! shell command, and the user's global permissions are merged in after an
//! agent's own defaults, so they can lift any ban. raum therefore defines its
//! own agent for the run, inline (`OPENCODE_CONFIG_CONTENT`, merged after the
//! user's and the project's config), and selects it with `--agent`.
//!
//! Its rules start with deny-all and then allow only what the run needs.
//! OpenCode rules are last-match-wins and an agent's own rules come after
//! everything else, so nothing the user or the project configured can widen
//! them; a tool the rules deny is never offered to the model.
//!
//! Should the agent not load, `opencode run` falls back to the default
//! agent. `OPENCODE_PERMISSION` — deny-all, applied to every agent before its
//! own rules — leaves that one no tools at all, so the run fails closed.

use serde_json::{Map, Value, json};

use super::launch::shell_single_quote;

/// Carries the inline config.
pub const CONFIG_ENV: &str = "OPENCODE_CONFIG_CONTENT";
/// Carries the rules every agent starts from.
pub const PERMISSION_ENV: &str = "OPENCODE_PERMISSION";
const DENY_ALL: &str = r#"{"*":"deny"}"#;

/// One agent, defined for one run.
#[derive(Debug, Clone, PartialEq)]
pub struct InlineAgent {
    pub name: &'static str,
    pub description: &'static str,
    /// Rules in order: deny-all first.
    pub permission: Map<String, Value>,
    /// Replaces OpenCode's own system prompt.
    pub prompt: Option<String>,
}

impl InlineAgent {
    /// An agent that may use `tools` and nothing else.
    pub fn new(name: &'static str, description: &'static str, tools: &[&str]) -> Self {
        let mut permission = Map::new();
        permission.insert("*".into(), "deny".into());
        for tool in tools {
            permission.insert((*tool).into(), "allow".into());
        }
        Self {
            name,
            description,
            permission,
            prompt: None,
        }
    }

    /// Also allow `tool` for inputs matching one of `allow` (OpenCode
    /// wildcards, e.g. `git log*` for the shell), except those matching one
    /// of `deny`; every other input is denied. `allow = ["*"]` allows every
    /// input but the denied ones. OpenCode's `*` also matches `/`.
    #[must_use]
    pub fn allow_matching(mut self, tool: &str, allow: &[&str], deny: &[&str]) -> Self {
        let mut rules = Map::new();
        if !allow.contains(&"*") {
            rules.insert("*".into(), "deny".into());
        }
        for pattern in allow {
            rules.insert((*pattern).into(), "allow".into());
        }
        for pattern in deny {
            rules.insert((*pattern).into(), "deny".into());
        }
        self.permission.insert(tool.into(), Value::Object(rules));
        self
    }

    #[must_use]
    pub fn with_prompt(mut self, prompt: &str) -> Self {
        self.prompt = Some(prompt.to_string());
        self
    }

    /// The inline config: this agent, and never sharing the session, taking
    /// snapshots or starting language servers.
    pub fn config(&self) -> Value {
        let mut agent = Map::new();
        agent.insert("mode".into(), "primary".into());
        agent.insert("description".into(), self.description.into());
        agent.insert("permission".into(), Value::Object(self.permission.clone()));
        if let Some(prompt) = &self.prompt {
            agent.insert("prompt".into(), prompt.as_str().into());
        }
        let mut agents = Map::new();
        agents.insert(self.name.into(), Value::Object(agent));
        json!({
            "agent": agents,
            "share": "disabled",
            "snapshot": false,
            "lsp": false,
        })
    }

    /// The environment of the run.
    pub fn env(&self) -> Vec<(String, String)> {
        vec![
            (CONFIG_ENV.to_string(), self.config().to_string()),
            (PERMISSION_ENV.to_string(), DENY_ALL.to_string()),
        ]
    }

    /// The same environment as the start of a shell command line:
    /// `env VAR='…' VAR='…'`, followed by the program. `env` rather than bare
    /// assignments so the line may be `exec`ed.
    pub fn shell_env(&self) -> String {
        let mut out = String::from("env");
        for (key, value) in self.env() {
            out.push(' ');
            out.push_str(&key);
            out.push('=');
            out.push_str(&shell_single_quote(&value));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_start_from_deny_all_and_patterns_keep_their_order() {
        let agent = InlineAgent::new("a", "d", &["read", "grep"]).allow_matching(
            "bash",
            &["git *"],
            &["git push --force*"],
        );
        let keys: Vec<&str> = agent.permission.keys().map(String::as_str).collect();
        assert_eq!(keys, ["*", "read", "grep", "bash"]);
        assert_eq!(agent.permission["*"], "deny");
        let bash: Vec<(&str, &str)> = agent.permission["bash"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str().unwrap()))
            .collect();
        assert_eq!(
            bash,
            [
                ("*", "deny"),
                ("git *", "allow"),
                ("git push --force*", "deny")
            ]
        );
    }

    /// Allowing everything but a few inputs: the catch-all allow comes first
    /// and the denials after it (last match wins), in place of the tool's
    /// plain `allow`.
    #[test]
    fn allowing_all_but_some_inputs_puts_the_denials_last() {
        let agent = InlineAgent::new("a", "d", &["read", "grep"]).allow_matching(
            "read",
            &["*"],
            &[".env", "*/.env"],
        );
        let keys: Vec<&str> = agent.permission.keys().map(String::as_str).collect();
        assert_eq!(keys, ["*", "read", "grep"]);
        let read: Vec<(&str, &str)> = agent.permission["read"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str().unwrap()))
            .collect();
        assert_eq!(read, [("*", "allow"), (".env", "deny"), ("*/.env", "deny")]);
    }

    #[test]
    fn the_run_gets_the_agent_and_a_deny_all_fallback() {
        let agent = InlineAgent::new("raum-x", "d", &["read"]).with_prompt("SYS");
        let env = agent.env();
        assert_eq!(env[1], (PERMISSION_ENV.to_string(), DENY_ALL.to_string()));
        let config: Value = serde_json::from_str(&env[0].1).unwrap();
        assert_eq!(config["agent"]["raum-x"]["prompt"], "SYS");
        assert_eq!(config["agent"]["raum-x"]["permission"]["read"], "allow");
        assert_eq!(config["share"], "disabled");
        assert!(
            agent
                .shell_env()
                .starts_with("env OPENCODE_CONFIG_CONTENT='{")
        );
    }
}
