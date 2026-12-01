//! The harness contract: everything Doppel needs from an agent harness it
//! runs headless, behind one trait.
//!
//! Doppel is its own harness on top of whichever agent harness it is given.
//! Callers never match on [`AgentKind`] to decide how to run, parse or price
//! a run: they ask [`harness_for`] for the [`HeadlessHarness`] and consult
//! its [`Capabilities`]. Supporting another harness is one more impl and one
//! more line in [`HARNESSES`].
//!
//! Doppel's runs map onto three command shapes ([`HeadlessMode`]):
//!
//! | Doppel run          | Mode       | Works in        | Tools                    | Answer   |
//! |---------------------|------------|-----------------|--------------------------|----------|
//! | look, chat, study   | `Triage`   | project root    | read the repository      | JSON ops |
//! | reflect             | `Triage`   | scratch         | (nothing to read)        | JSON ops |
//! | dependency scout    | `Scout`    | scratch         | web only, no file tools  | JSON ops |
//! | investigate, ideas  | `Research` | project root    | read the repository, web | prose    |
//!
//! Every run is read-only, enforced by the harness itself (an OS sandbox or a
//! tool allow-list raum sets for the run), never only asked for in the
//! prompt; see [`ReadOnly`].

mod claude;
mod codex;
mod opencode;

use std::path::Path;

use serde_json::Value;

use super::headless::{HeadlessMode, HeadlessSpec, RunUsage};
use super::model::DoppelOps;
use crate::agent::AgentKind;
use crate::harness::ModelOverride;

pub use claude::ClaudeCode;
pub use codex::Codex;
pub use opencode::OpenCode;

/// Every harness Doppel can run on, in the order it prefers them when
/// nothing is pinned. A new harness is one line here.
pub static HARNESSES: &[&dyn HeadlessHarness] = &[&ClaudeCode, &Codex, &OpenCode];

/// The contract for `kind`, or `None` when Doppel cannot run on it (the
/// plain shell).
pub fn harness_for(kind: AgentKind) -> Option<&'static dyn HeadlessHarness> {
    HARNESSES.iter().copied().find(|h| h.kind() == kind)
}

/// What Doppel needs from one agent harness.
pub trait HeadlessHarness: Sync {
    fn kind(&self) -> AgentKind;

    fn capabilities(&self) -> Capabilities;

    /// Model for `tier` when the user pinned none. `None` = the harness's
    /// own configured default.
    fn default_model(&self, tier: ModelTier) -> Option<ModelOverride>;

    /// The child process for one run. Read-only is enforced here.
    fn spec(&self, run: &RunRequest<'_>) -> HeadlessSpec;

    /// What the run consumed, as the harness itself reported it.
    fn usage(&self, stdout: &str) -> RunUsage;

    /// The ops object of a `Triage` or `Scout` run. `last_message` is the
    /// content of [`HeadlessSpec::last_message_file`] when there is one.
    fn ops(&self, stdout: &str, last_message: Option<&str>) -> Result<DoppelOps, String>;

    /// The prose answer of a `Research` run (may be empty).
    fn prose(&self, stdout: &str, last_message: Option<&str>) -> Result<String, String>;

    /// How much of the user's plan is used (0.29 = 29 %), the fullest window
    /// the run reported. `None` when it reported none.
    fn plan_utilization(&self, _stdout: &str) -> Option<f64> {
        None
    }

    /// Hand the plan readings in a run's output to the usage readout.
    fn record_plan_readings(&self, _stdout: &str) {}

    /// Flags for an interactive fix session in a fresh worktree, appended
    /// after the user's own launch flags `own`: the least that lets it edit,
    /// commit, push and open a pull request without stopping at every step —
    /// never a skip-all-permissions flag, never merging. Where `own` already
    /// picks a permission posture, theirs stands and nothing wider is added.
    /// `git_dir` is the repository's shared git directory: a linked worktree
    /// commits there, outside a sandboxed checkout. `None` = nothing to add.
    fn fix_flags(&self, _own: Option<&str>, _git_dir: Option<&str>) -> Option<String> {
        None
    }
}

/// What a harness can do for Doppel. Callers branch on these, never on the
/// harness's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// The harness validates the final answer against the JSON Schema
    /// itself. Without it the schema rides in the prompt and the answer is
    /// dug out of prose.
    pub structured_output: bool,
    /// It can search the web.
    pub web_search: bool,
    /// It can open a URL it already knows.
    pub web_fetch: bool,
    /// How read-only is guaranteed.
    pub read_only: ReadOnly,
    /// A look can read the repository with its own tools.
    pub reads_repo: bool,
    /// A run leaves no session behind in the harness's history (raum finds
    /// a pane's transcript as "the newest session in this directory").
    pub ephemeral: bool,
    /// Its output carries the utilization of the user's plan windows.
    pub reports_plan_use: bool,
    /// It prices its own runs.
    pub reports_cost: bool,
}

impl Capabilities {
    /// It can go online at all — what a research scout needs.
    pub fn online(&self) -> bool {
        self.web_search || self.web_fetch
    }
}

/// How a harness keeps a run from changing anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnly {
    /// An OS sandbox: tools run, but cannot write or reach the network.
    Sandbox,
    /// Only reading tools exist in the run; everything else is removed.
    ToolAllowList,
}

/// Which model a run wants when the user pinned none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelTier {
    /// The constant background work: looks, chat, study, scouts.
    Cheap,
    /// Investigations and ideas.
    Strong,
}

/// One run, as Doppel asks for it.
#[derive(Debug, Clone, Copy)]
pub struct RunRequest<'a> {
    pub mode: HeadlessMode<'a>,
    pub model: Option<&'a ModelOverride>,
    pub system_prompt: &'a str,
    pub prompt: &'a str,
    /// Where a run that reads the project works. A scout ignores it.
    pub project_root: &'a Path,
    /// A raum-owned directory: schema and last-message files, and a scout's
    /// working directory.
    pub scratch: &'a Path,
}

impl RunRequest<'_> {
    pub fn model_id(&self) -> Option<String> {
        self.model
            .map(|m| m.model.trim())
            .filter(|m| !m.is_empty())
            .map(str::to_string)
    }

    pub fn effort(&self) -> Option<String> {
        self.model
            .and_then(|m| m.effort.as_deref())
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(str::to_string)
    }

    /// The answer's JSON Schema as text; `None` for a prose answer.
    pub fn schema(&self) -> Option<String> {
        match self.mode {
            HeadlessMode::Triage { schema } | HeadlessMode::Scout { schema } => {
                Some(schema.to_string())
            }
            HeadlessMode::Research => None,
        }
    }

    pub fn research(&self) -> bool {
        matches!(self.mode, HeadlessMode::Research)
    }

    /// May use the web.
    pub fn online(&self) -> bool {
        !matches!(self.mode, HeadlessMode::Triage { .. })
    }

    /// A scout reads pages anyone can write. It gets no way to read the
    /// project while it does: no file tools, and an empty working directory.
    /// What it needs to know about the code is in its brief.
    pub fn scout(&self) -> bool {
        matches!(self.mode, HeadlessMode::Scout { .. })
    }

    pub fn workdir(&self) -> &Path {
        if self.scout() {
            self.scratch
        } else {
            self.project_root
        }
    }
}

/// `flags` already holds one of `tokens` as an argument of its own (or
/// `token=…`).
fn has_flag(flags: Option<&str>, tokens: &[&str]) -> bool {
    flags.is_some_and(|f| {
        f.split_whitespace().any(|part| {
            tokens
                .iter()
                .any(|t| part == *t || part.starts_with(&format!("{t}=")))
        })
    })
}

/// The answer contract for a harness without structured output.
fn schema_contract(schema: &str) -> String {
    format!(
        "Answer with ONE JSON object and nothing else. It must validate against this JSON \
         Schema:\n{schema}"
    )
}

fn json_lines(stdout: &str) -> impl Iterator<Item = Value> + '_ {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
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

    /// Exhaustive on purpose: a new `AgentKind` does not compile here until
    /// someone decides whether Doppel runs on it.
    fn runs_on(kind: AgentKind) -> bool {
        match kind {
            AgentKind::ClaudeCode | AgentKind::Codex | AgentKind::OpenCode => true,
            AgentKind::Shell => false,
        }
    }

    #[test]
    fn every_agent_harness_has_a_contract_and_the_shell_has_none() {
        for kind in [
            AgentKind::Shell,
            AgentKind::ClaudeCode,
            AgentKind::Codex,
            AgentKind::OpenCode,
        ] {
            assert_eq!(harness_for(kind).is_some(), runs_on(kind), "{kind:?}");
            if let Some(h) = harness_for(kind) {
                assert_eq!(h.kind(), kind);
            }
        }
        let mut kinds: Vec<AgentKind> = HARNESSES.iter().map(|h| h.kind()).collect();
        kinds.dedup();
        assert_eq!(kinds.len(), HARNESSES.len(), "one impl per harness");
    }

    /// Doppel's promise, per harness: every run shape is read-only, a scout
    /// never sees the project, and only online shapes get the web.
    #[test]
    fn every_harness_runs_every_shape_read_only() {
        let schema = ops_schema();
        for h in HARNESSES {
            let caps = h.capabilities();
            assert!(caps.online(), "{:?}: scouts need the web", h.kind());
            for mode in [
                HeadlessMode::Triage { schema: &schema },
                HeadlessMode::Scout { schema: &schema },
                HeadlessMode::Research,
            ] {
                let run = RunRequest {
                    mode,
                    model: None,
                    system_prompt: "SYS",
                    prompt: "PROMPT",
                    project_root: Path::new("/repo"),
                    scratch: Path::new("/state/doppel/p"),
                };
                let spec = h.spec(&run);
                assert_eq!(spec.program, h.kind().binary_name());
                if run.scout() {
                    assert_eq!(spec.cwd, Path::new("/state/doppel/p"), "{:?}", h.kind());
                    assert!(!spec.reads_repo);
                } else {
                    assert_eq!(spec.cwd, Path::new("/repo"));
                    assert_eq!(spec.reads_repo, caps.reads_repo);
                }
            }
        }
    }

    #[test]
    fn only_the_cheap_tier_has_built_in_defaults() {
        for h in HARNESSES {
            assert!(
                h.default_model(ModelTier::Strong).is_none(),
                "{:?}",
                h.kind()
            );
        }
        assert!(ClaudeCode.default_model(ModelTier::Cheap).is_some());
        assert!(Codex.default_model(ModelTier::Cheap).is_some());
        // Provider-qualified and user-specific: nothing to guess.
        assert!(OpenCode.default_model(ModelTier::Cheap).is_none());
    }

    #[test]
    fn extract_ops_takes_the_last_object_and_skips_unrelated_json() {
        let text = r#"{"x":1} first {"ops":[{"op":"add"}]} then {"ops":[]} end {"#;
        assert_eq!(extract_ops(text), Some(DoppelOps::default()));
        assert_eq!(extract_ops("no json here"), None);
        assert_eq!(extract_ops(r#"{"ops":"nope"}"#), None);
    }
}
