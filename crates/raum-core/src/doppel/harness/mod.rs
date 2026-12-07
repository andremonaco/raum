//! The harness contract: everything doppel needs from an agent harness it
//! runs headless, behind one trait.
//!
//! doppel is its own harness on top of whichever agent harness it is given.
//! Callers never match on [`AgentKind`] to decide how to run, parse or price
//! a run: they ask [`harness_for`] for the [`HeadlessHarness`] and consult
//! its [`Capabilities`]. Supporting another harness is one more impl and one
//! more line in [`HARNESSES`].
//!
//! doppel's runs map onto four command shapes ([`HeadlessMode`]):
//!
//! | doppel run          | Mode       | Works in        | Tools                    | Answer   |
//! |---------------------|------------|-----------------|--------------------------|----------|
//! | look, chat          | `Triage`   | project root    | read the repository      | JSON ops |
//! | reflect             | `Triage`   | scratch         | (nothing to read)        | JSON ops |
//! | hydration (study)   | `Digest`   | scratch         | none at all              | JSON ops |
//! | dependency scout    | `Scout`    | scratch         | web only, no file tools  | JSON ops |
//! | investigate, ideas  | `Research` | project root    | read the repository, web | prose    |
//!
//! Every run is read-only, enforced by the harness itself (an OS sandbox or a
//! tool allow-list raum sets for the run), never only asked for in the
//! prompt; see [`ReadOnly`]. Where the harness can enforce it, a run that
//! reads the project is also kept out of the credential files
//! ([`Capabilities::denies_secret_paths`]).
//!
//! Worktree setup ([`crate::worktree_setup`]) runs on the same contract but
//! is not a doppel run: it is an [`UnattendedRun`] with its own flags, its
//! transcript on stdout ([`HeadlessHarness::unattended_command`]).

mod claude;
mod codex;
mod opencode;

use std::path::Path;

use serde_json::Value;

use super::headless::{HeadlessMode, HeadlessSpec, RunUsage};
use super::model::DoppelOps;
use crate::agent::AgentKind;
use crate::harness::ModelOverride;
use crate::harness::launch::shell_single_quote;

pub use claude::ClaudeCode;
pub use codex::Codex;
pub use opencode::OpenCode;

/// Every harness doppel and worktree setup can run on, in the order it prefers them when
/// nothing is pinned. A new harness is one line here.
pub static HARNESSES: &[&dyn HeadlessHarness] = &[&ClaudeCode, &Codex, &OpenCode];

/// The contract for `kind`, or `None` when doppel cannot run on it (the
/// plain shell).
pub fn harness_for(kind: AgentKind) -> Option<&'static dyn HeadlessHarness> {
    HARNESSES.iter().copied().find(|h| h.kind() == kind)
}

/// What doppel needs from one agent harness.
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

    /// The model a run uses when it is given none: the default in the
    /// user's own config of the harness. What prices a run whose harness
    /// reports no cost (see [`RunUsage::priced`]); `None` when it cannot be
    /// read.
    fn own_model(&self) -> Option<String> {
        None
    }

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

    /// Flags for a [`Self::unattended_command`] line that deny the run's reading
    /// tools the [`SECRET_PATH_GLOBS`](super::secrets::SECRET_PATH_GLOBS)
    /// files, shell-quoted, ready to append. `Some` exactly when
    /// [`Capabilities::denies_secret_paths`] is true.
    fn secret_deny_flags(&self) -> Option<String> {
        None
    }

    /// The `sh -c` line that runs one prompt non-interactively, its
    /// transcript on stdout. A shell string rather than a [`HeadlessSpec`]
    /// because the flags ([`UnattendedRun::flags`]) are one.
    fn unattended_command(&self, run: &UnattendedRun<'_>) -> String;
}

/// One prompt run unattended outside doppel, as worktree setup asks for it.
#[derive(Debug, Clone, Copy)]
pub struct UnattendedRun<'a> {
    /// The instructions, placeholders filled.
    pub prompt: &'a str,
    /// What the run is told on top: unattended, how to answer. Goes into the
    /// system prompt where the harness has one and after the prompt
    /// elsewhere.
    pub contract: &'a str,
    /// The run's permissions and output flags. Spliced in unquoted: a shell
    /// string.
    pub flags: &'a str,
}

impl UnattendedRun<'_> {
    /// The flags ready to append to the harness's command: empty, or a
    /// leading space and the flags.
    pub fn flags_suffix(&self) -> String {
        let flags = self.flags.trim();
        if flags.is_empty() {
            String::new()
        } else {
            format!(" {flags}")
        }
    }

    /// Prompt and contract as one shell-quoted argument, for a harness
    /// without a system-prompt flag.
    pub fn prompt_with_contract(&self) -> String {
        shell_single_quote(&format!("{}\n\n{}", self.prompt, self.contract))
    }
}

/// What a harness can do for doppel. Callers branch on these, never on the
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
    /// A run that reads the project cannot read the files
    /// [`is_secret_path`](crate::doppel::secrets::is_secret_path) names
    /// ([`SECRET_PATH_GLOBS`](crate::doppel::secrets::SECRET_PATH_GLOBS)) —
    /// not with any tool it has: raum hands the
    /// harness deny rules for every tool that reads, searches or lists
    /// files, and the harness enforces them. `false` where a look's tools
    /// can still open them: nothing but the model's own judgement keeps it
    /// from doing so. A digest and a scout read no files on any harness, so
    /// this is about looks, chat, reflection and research.
    pub denies_secret_paths: bool,
    /// A run leaves no session behind in the harness's history (raum finds
    /// a pane's transcript as "the newest session in this directory").
    pub ephemeral: bool,
    /// Its output carries the utilization of the user's plan windows.
    pub reports_plan_use: bool,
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

/// One run, as doppel asks for it.
#[derive(Debug, Clone, Copy)]
pub struct RunRequest<'a> {
    pub mode: HeadlessMode<'a>,
    pub model: Option<&'a ModelOverride>,
    pub system_prompt: &'a str,
    pub prompt: &'a str,
    /// Where a run that reads the project works. A scout and a digest
    /// ignore it.
    pub project_root: &'a Path,
    /// A raum-owned directory: schema and last-message files, and the
    /// working directory of a scout or a digest.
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
            HeadlessMode::Triage { schema }
            | HeadlessMode::Scout { schema }
            | HeadlessMode::Digest { schema } => Some(schema.to_string()),
            HeadlessMode::Research => None,
        }
    }

    pub fn research(&self) -> bool {
        matches!(self.mode, HeadlessMode::Research)
    }

    /// May use the web.
    pub fn online(&self) -> bool {
        matches!(
            self.mode,
            HeadlessMode::Scout { .. } | HeadlessMode::Research
        )
    }

    /// A scout reads pages anyone can write. It gets no way to read the
    /// project while it does: no file tools, and an empty working directory.
    /// What it needs to know about the code is in its brief.
    pub fn scout(&self) -> bool {
        matches!(self.mode, HeadlessMode::Scout { .. })
    }

    /// A digest gets no tools at all: everything it may see is in its
    /// prompt, read and redacted by raum.
    pub fn digest(&self) -> bool {
        matches!(self.mode, HeadlessMode::Digest { .. })
    }

    /// The run gets tools that read files in the project root.
    pub fn reads_project(&self) -> bool {
        !self.scout() && !self.digest()
    }

    /// The project root for a run that reads it; the empty scratch
    /// directory for one that must not.
    pub fn workdir(&self) -> &Path {
        if self.reads_project() {
            self.project_root
        } else {
            self.scratch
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
    use crate::doppel::secrets::SECRET_PATH_GLOBS;

    /// A harness that says it denies credential files gives the flags for
    /// it, and only such a harness does; each glob is in them.
    #[test]
    fn secret_deny_flags_follow_the_capability() {
        for h in HARNESSES {
            let flags = h.secret_deny_flags();
            assert_eq!(
                flags.is_some(),
                h.capabilities().denies_secret_paths,
                "{:?}",
                h.kind()
            );
            if let Some(flags) = flags {
                // Each harness's own tests check the syntax.
                for glob in SECRET_PATH_GLOBS {
                    assert!(flags.contains(glob), "{:?}: {glob}", h.kind());
                }
            }
        }
    }

    /// Exhaustive on purpose: a new `AgentKind` does not compile here until
    /// someone decides whether doppel runs on it.
    fn runs_on(kind: AgentKind) -> bool {
        match kind {
            AgentKind::ClaudeCode | AgentKind::Codex | AgentKind::OpenCode => true,
            AgentKind::Shell => false,
        }
    }

    /// A shipping reviewer gets `git` and `gh` by subcommand: no global
    /// option, no `git config`, no `gh alias` / `extension`, and every
    /// denial narrows a command it was given.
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

    /// doppel's promise, per harness: every run shape is read-only, a scout
    /// and a digest never see the project, only online shapes get the web,
    /// and a harness that claims `denies_secret_paths` denies them wherever
    /// a run reads. Each harness's own tests check the flags that keep the
    /// promise.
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
                HeadlessMode::Digest { schema: &schema },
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
                assert_eq!(run.schema().is_some(), !run.research());
                if run.reads_project() {
                    assert_eq!(spec.cwd, Path::new("/repo"));
                    assert_eq!(spec.reads_repo, caps.reads_repo);
                    // A harness that claims to keep credential files closed
                    // hands it every one of them, in every shape that
                    // reads. (Each harness's own tests check the syntax.)
                    if caps.denies_secret_paths {
                        let handed = |file: &str| {
                            spec.args
                                .iter()
                                .chain(spec.env.iter().map(|(_, v)| v))
                                .any(|a| a.contains(file))
                        };
                        for glob in SECRET_PATH_GLOBS {
                            let file = glob.trim_start_matches("**/").trim_end_matches("/**");
                            assert!(
                                handed(file),
                                "{:?} {mode:?}: nothing denies {glob}",
                                h.kind()
                            );
                        }
                    }
                } else {
                    assert_eq!(spec.cwd, Path::new("/state/doppel/p"), "{:?}", h.kind());
                    assert!(!spec.reads_repo);
                }
                if run.digest() {
                    // Nothing to read and nowhere to go: not online, and the
                    // project root is never handed to the harness.
                    assert!(!run.online());
                    assert!(
                        !spec.args.iter().any(|a| a.contains("/repo")),
                        "{:?}",
                        h.kind()
                    );
                    assert!(
                        !spec.env.iter().any(|(_, v)| v.contains("/repo")),
                        "{:?}",
                        h.kind()
                    );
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
