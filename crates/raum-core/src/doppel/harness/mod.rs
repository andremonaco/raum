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
//! The pull-request review gate ([`crate::review::gate`]) runs on the same
//! contract but is not a doppel run: a reviewer is a [`GateRun`], its
//! permissions follow its role ([`HeadlessHarness::gate_flags`] — a ship
//! reviewer writes and pushes), and its transcript goes to a log the gate
//! reads the verdict from ([`HeadlessHarness::gate_command`]).

mod claude;
mod codex;
mod opencode;

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::headless::{HeadlessMode, HeadlessSpec, RunUsage};
use super::model::DoppelOps;
use crate::agent::AgentKind;
use crate::config::GateRole;
use crate::harness::ModelOverride;
use crate::harness::launch::shell_single_quote;

pub use claude::ClaudeCode;
pub use codex::Codex;
pub use opencode::{OpenCode, gate_agent as opencode_gate_agent};

/// Every harness doppel and the review gate can run on, in the order it prefers them when
/// nothing is pinned. A new harness is one line here.
pub static HARNESSES: &[&dyn HeadlessHarness] = &[&ClaudeCode, &Codex, &OpenCode];

/// The contract for `kind`, or `None` when doppel cannot run on it (the
/// plain shell).
pub fn harness_for(kind: AgentKind) -> Option<&'static dyn HeadlessHarness> {
    HARNESSES.iter().copied().find(|h| h.kind() == kind)
}

/// The harness a fix doppel starts on its own runs on: the project's own if
/// it can run an isolated worker ([`Capabilities::isolated_worker`]), else
/// the first installed one that can, else `None` (doppel starts no fix; the
/// card recommends it to the developer, whose click runs it on the
/// project's harness).
pub fn fix_harness(
    project: Option<AgentKind>,
    installed: &[AgentKind],
) -> Option<&'static dyn HeadlessHarness> {
    let usable = |h: &&'static dyn HeadlessHarness| {
        installed.contains(&h.kind()) && h.capabilities().isolated_worker
    };
    project
        .and_then(harness_for)
        .filter(usable)
        .or_else(|| HARNESSES.iter().copied().find(usable))
}

/// The git directories a fix session in a linked worktree may write to
/// besides its checkout, for [`HeadlessHarness::worker_flags`]: the shared
/// git directory's `objects`, `refs` and `logs` (where its commits and its
/// branch land) and the worktree's own git directory (`worktrees/<name>`:
/// its `HEAD` and index). Never `config` or `hooks`: a session that could
/// write them could add a remote, a credential helper or a hook that runs
/// outside the sandbox. `git_dir` is left out when it is the shared
/// directory itself (a main checkout): only linked worktrees are given.
pub fn worker_git_dirs(common_dir: &Path, git_dir: &Path) -> Vec<String> {
    let mut dirs: Vec<String> = ["objects", "refs", "logs"]
        .iter()
        .map(|d| common_dir.join(d).to_string_lossy().into_owned())
        .collect();
    let own = git_dir.to_string_lossy().into_owned();
    if git_dir != common_dir && git_dir.starts_with(common_dir.join("worktrees")) {
        dirs.push(own);
    }
    dirs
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

    /// The ops object of a `Triage` or `Scout` run. `last_message` is the
    /// content of [`HeadlessSpec::last_message_file`] when there is one.
    fn ops(&self, stdout: &str, last_message: Option<&str>) -> Result<DoppelOps, String>;

    /// The prose answer of a `Research` run (may be empty).
    fn prose(&self, stdout: &str, last_message: Option<&str>) -> Result<String, String>;

    /// The JSON object a run with a schema of its own answered (a duty
    /// step's), whatever its shape: the last object in its final message.
    /// Its caller checks every field.
    fn answer(&self, stdout: &str, last_message: Option<&str>) -> Result<Value, String> {
        let text = self.prose(stdout, last_message)?;
        extract_object(&text).ok_or_else(|| "the run returned no JSON object".to_string())
    }

    /// How much of the user's plan is used (0.29 = 29 %), the fullest window
    /// the run reported. `None` when it reported none.
    fn plan_utilization(&self, _stdout: &str) -> Option<f64> {
        None
    }

    /// Hand the plan readings in a run's output to the usage readout.
    fn record_plan_readings(&self, _stdout: &str) {}

    /// Flags for an isolated fix session in the fresh worktree `worktree`
    /// ([`Capabilities::isolated_worker`]): it edits files, runs the
    /// project's checks and commits, and nothing it runs can reach a remote.
    /// Every command sits in an OS sandbox without network that writes only
    /// to the worktree and `git_dirs` ([`worker_git_dirs`]: the shared git
    /// directory's `objects`, `refs` and `logs` and this worktree's own
    /// `worktrees/<name>`, never `config` or `hooks`), with no MCP servers
    /// or plugins. The user's own launch flags are never added to these.
    /// `None` when this harness cannot run one.
    fn worker_flags(&self, _worktree: &Path, _git_dirs: &[String]) -> Option<String> {
        None
    }

    /// Flags for a gate reviewer of `role` on a branch doppel's fix runs on
    /// ([`GatePosture::Isolated`](crate::review::gate::GatePosture::Isolated)),
    /// for [`Self::gate_command`]: **ship** gets the sandbox of
    /// [`Self::worker_flags`] (commits, never pushes; no one to ask, so
    /// nothing outside it runs), **review** the read-only sandbox, both
    /// without network, MCP servers or plugins and none of the reviewer's
    /// own flags. `None` where the harness cannot
    /// ([`Capabilities::isolated_worker`], [`Capabilities::isolated_review`]).
    fn gate_isolated_flags(
        &self,
        _role: GateRole,
        _worktree: &Path,
        _git_dirs: &[String],
    ) -> Option<String> {
        None
    }

    /// Flags for a [`Self::gate_command`] line that deny the run's reading
    /// tools the [`SECRET_PATH_GLOBS`](super::secrets::SECRET_PATH_GLOBS)
    /// files, shell-quoted, ready to append. `Some` exactly when
    /// [`Capabilities::denies_secret_paths`] is true.
    fn secret_deny_flags(&self) -> Option<String> {
        None
    }

    /// The permissions an unattended review-gate reviewer of `role` needs,
    /// as flags for [`Self::gate_command`]. Least privilege for the job:
    /// **ship** may edit, run `git` and `gh` and reach the network to push,
    /// but not merge and not run arbitrary commands; **review** only reads.
    /// `{git-dir}` stands for the repository's shared git directory. A
    /// harness that takes permissions from config selects a raum-owned agent
    /// here and defines it in `gate_command`.
    fn gate_flags(&self, role: GateRole) -> &'static str;

    /// The `sh -c` line that runs one gate reviewer non-interactively, its
    /// transcript on stdout. A shell string rather than a [`HeadlessSpec`]
    /// because the user's own flags ([`GateRun::flags`]) are one.
    fn gate_command(&self, run: &GateRun<'_>) -> String;

    /// The files in a project root this harness reads as standing
    /// instructions, relative to the root, in tiers: it reads every file of
    /// the first tier that has one that exists, and nothing of the tiers
    /// after it (a fallback, or a file that overrides another). Used to
    /// pick where a line the developer keeps typing is written down
    /// (`instructions::instruction_target`).
    fn project_instruction_files(&self) -> &'static [&'static [&'static str]];

    /// The developer's own instruction file for this harness, under `home`.
    fn user_instruction_file(&self, home: &Path) -> Option<PathBuf>;

    /// How a file this harness reads pulls in another one: this prefix
    /// directly before the other file's path (`@AGENTS.md`). `None` when it
    /// cannot.
    fn instruction_import(&self) -> Option<&'static str> {
        None
    }
}

/// The shell commands a shipping gate reviewer may run, as word prefixes
/// (`git commit` allows `git commit -m …`), on every harness that can
/// restrict commands ([`HeadlessHarness::gate_flags`]). `git` by subcommand,
/// never `git *`: git's global options come before the subcommand, so none of
/// them can be given — not `-c` / `--config-env` (`alias.*`,
/// `core.sshCommand`, `core.pager`, `core.fsmonitor`, `core.hooksPath`,
/// `credential.helper` run commands), not `-C`, `--exec-path`; and
/// `git config` itself is not here. `gh` by subcommand too, and only those
/// that read (the ship routine asks for nothing on GitHub but `git push`):
/// `gh pr merge`, `close`, `ready`, `edit`, `comment`, `gh run cancel`,
/// `rerun`, `delete`, `gh issue create`, … match nothing, nor do `gh alias`,
/// `gh extension`, `gh config`, `gh auth` and the user's own aliases and
/// extensions. A variable in front (`GIT_CONFIG_COUNT=1 git …`,
/// `GH_REPO=… gh …`) or an absolute path matches none of these.
pub const SHIP_COMMANDS: &[&str] = &[
    "git status",
    "git diff",
    "git log",
    "git show",
    "git blame",
    "git grep",
    "git ls-files",
    "git rev-parse",
    "git rev-list",
    "git merge-base",
    "git describe",
    "git shortlog",
    "git branch",
    "git add",
    "git rm",
    "git mv",
    "git restore",
    "git commit",
    "git revert",
    "git cherry-pick",
    "git rebase",
    "git merge",
    "git fetch",
    "git pull",
    "git push",
    "gh pr view",
    "gh pr diff",
    "gh pr checks",
    "gh pr list",
    "gh pr status",
    "gh api",
    "gh run view",
    "gh run list",
    "gh run watch",
    "gh issue view",
    "gh issue list",
    "gh search",
    "gh status",
    "gh repo view",
    "gh release view",
    "gh release list",
    "gh workflow view",
    "gh workflow list",
];

/// What a shipping gate reviewer may never run even where [`SHIP_COMMANDS`]
/// allow it, as patterns in which `*` stands for any text (both harnesses
/// match against the whole command text): merging, every `gh api` call that
/// is not a plain GET (`-X` / `--method`, fields, a body, GraphQL — a query
/// is a field, a mutation a write), and the options that make an allowed git
/// command run another program. Long options match anywhere, so quoting them
/// does not slip past; short ones need a space or a quote in front, so they
/// do not catch an endpoint like `repos/o/my-fork`.
pub const SHIP_DENIED: &[&str] = &[
    "gh pr merge*",
    // gh takes flags before the subcommand (`gh pr -R o/r merge 1`), where
    // no allowed prefix can tell which subcommand follows.
    "gh pr -*",
    "gh run -*",
    "gh issue -*",
    "gh repo -*",
    "gh release -*",
    "gh workflow -*",
    "gh api*-X*",
    "gh api*--method*",
    "gh api* -f*",
    "gh api*'-f*",
    "gh api*\"-f*",
    "gh api* -F*",
    "gh api*'-F*",
    "gh api*\"-F*",
    "gh api*--field*",
    "gh api*--raw-field*",
    "gh api*--input*",
    "gh api*graphql*",
    "git push*--receive-pack*",
    "git push*--exec*",
    // No force, no deleting, no pushing to the default branch: a second
    // layer under branch protection. `--force*` also covers
    // `--force-with-lease` and `--force-if-includes`. Two-letter clusters
    // leave out `-n` (`--dry-run`): a dry run pushes nothing.
    "git push*--force*",
    "git push* -f*",
    "git push*'-f*",
    "git push*\"-f*",
    "git push* -uf*",
    "git push* -vf*",
    "git push* -qf*",
    "git push* +*",
    "git push*'+*",
    "git push*\"+*",
    "git push*--mirror*",
    "git push*--all*",
    "git push*--prune*",
    "git push*--delete*",
    "git push* -d*",
    "git push*'-d*",
    "git push*\"-d*",
    "git push* -ud*",
    "git push* -vd*",
    "git push* -qd*",
    // `:branch` deletes it. `**`, not `*`, at the end: Claude Code reads a
    // rule ending in `:*` as its legacy prefix syntax.
    "git push* :**",
    "git push*':**",
    "git push*\":**",
    "git push* main",
    "git push* main *",
    "git push*:main",
    "git push*:main *",
    "git push*/main",
    "git push*/main *",
    "git push*'main'*",
    "git push*\"main\"*",
    "git push*:main'*",
    "git push*:main\"*",
    "git push*/main'*",
    "git push*/main\"*",
    "git push* master",
    "git push* master *",
    "git push*:master",
    "git push*:master *",
    "git push*/master",
    "git push*/master *",
    "git push*'master'*",
    "git push*\"master\"*",
    "git push*:master'*",
    "git push*:master\"*",
    "git push*/master'*",
    "git push*/master\"*",
    "git fetch*--upload-pack*",
    "git pull*--upload-pack*",
    "git rebase* -x*",
    "git rebase*'-x*",
    "git rebase*\"-x*",
    "git rebase*--exec*",
    "git grep* -O*",
    "git grep*'-O*",
    "git grep*\"-O*",
    "git grep*--open-files-in-pager*",
];

/// One review-gate reviewer, as the gate asks for it.
#[derive(Debug, Clone, Copy)]
pub struct GateRun<'a> {
    pub role: GateRole,
    /// The reviewer's instructions, placeholders filled.
    pub prompt: &'a str,
    /// What every reviewer is told on top: unattended, never merge, end with
    /// the verdict line. Goes into the system prompt where the harness has
    /// one (a custom slash-command prompt then stays a bare slash command)
    /// and after the prompt elsewhere.
    pub contract: &'a str,
    /// The user's own flags, replacing [`HeadlessHarness::gate_flags`].
    /// Spliced in unquoted: a shell string, like the flags in Settings →
    /// Harnesses.
    pub flags: Option<&'a str>,
    /// The repository's shared git directory, for `{git-dir}`.
    pub git_dir: &'a str,
}

impl GateRun<'_> {
    /// The user's flags, when they set any.
    pub fn custom_flags(&self) -> Option<&str> {
        self.flags.map(str::trim).filter(|f| !f.is_empty())
    }

    /// The flags of this run on `harness`, ready to append to its command:
    /// empty, or a leading space and the flags with `{git-dir}` filled in.
    pub fn flags_for(&self, harness: &dyn HeadlessHarness) -> String {
        let flags = self
            .custom_flags()
            .unwrap_or_else(|| harness.gate_flags(self.role))
            .replace("{git-dir}", &shell_single_quote(self.git_dir));
        if flags.is_empty() {
            flags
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
    /// It prices its own runs.
    pub reports_cost: bool,
    /// It can run a fix session that cannot publish
    /// ([`HeadlessHarness::worker_flags`]). True only where a test proves
    /// it: inside the session `git push` to an https remote, `ssh -T` and
    /// `curl` fail and `git commit` succeeds. Deny lists of commands and
    /// cleared environment variables do not count: credential files stay
    /// reachable without a sandbox.
    pub isolated_worker: bool,
    /// Its read-only review-gate reviewer ([`HeadlessHarness::gate_flags`]
    /// for `Review`) runs in such a sandbox too: no network, no writes.
    pub isolated_review: bool,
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
            HeadlessMode::Research { .. } => None,
        }
    }

    pub fn research(&self) -> bool {
        matches!(self.mode, HeadlessMode::Research { .. })
    }

    /// May use the web: a scout, and research with the web (one the
    /// developer clicked, or one doppel started where `research_web` is on).
    pub fn online(&self) -> bool {
        matches!(
            self.mode,
            HeadlessMode::Scout { .. } | HeadlessMode::Research { web: true }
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

/// The last JSON object in `text` that is not inside another one.
/// Tolerates prose and code fences around it.
fn extract_object(text: &str) -> Option<Value> {
    let mut found = None;
    let mut from = 0;
    while let Some(rel) = text[from..].find('{') {
        let start = from + rel;
        let mut stream = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>();
        match stream.next() {
            Some(Ok(value)) if value.is_object() => {
                found = Some(value);
                from = start + stream.byte_offset().max(1);
            }
            _ => from = start + 1,
        }
    }
    found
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
    fn ship_commands_leave_out_what_runs_other_programs() {
        for cmd in SHIP_COMMANDS {
            let mut words = cmd.split(' ');
            assert!(matches!(words.next(), Some("git" | "gh")), "{cmd}");
            let sub = words.next().unwrap_or_default();
            assert!(
                !sub.is_empty() && !sub.starts_with('-'),
                "{cmd}: a subcommand"
            );
            assert!(
                ![
                    "config",
                    "alias",
                    "extension",
                    "ext",
                    "auth",
                    "submodule",
                    "bisect"
                ]
                .contains(&sub),
                "{cmd}"
            );
        }
        for pattern in SHIP_DENIED {
            assert!(
                SHIP_COMMANDS.iter().any(|c| {
                    let group: Vec<&str> = c.splitn(3, ' ').take(2).collect();
                    pattern.starts_with(&group.join(" "))
                }),
                "{pattern} narrows an allowed command"
            );
        }
        // Every gh group allowed by subcommand denies flags in front of the
        // subcommand, where no prefix can tell which one follows.
        for cmd in SHIP_COMMANDS.iter().filter(|c| c.split(' ').count() == 3) {
            let group: Vec<&str> = cmd.split(' ').take(2).collect();
            let rule = format!("{} -*", group.join(" "));
            assert!(SHIP_DENIED.contains(&rule.as_str()), "{rule}");
        }
    }

    /// `*` stands for any text, the whole command must match.
    fn glob(pattern: &str, text: &str) -> bool {
        match pattern.split_once('*') {
            None => pattern == text,
            Some((head, rest)) => {
                text.starts_with(head)
                    && (head.len()..=text.len())
                        .filter(|&i| text.is_char_boundary(i))
                        .any(|i| glob(rest, &text[i..]))
            }
        }
    }

    /// Whether the policy lets a shipping reviewer run `command`, read the
    /// way Claude Code reads its rules: an allowed prefix as the whole
    /// command or followed by a space, and no denial matching.
    fn ship_may_run(command: &str) -> bool {
        let allowed = SHIP_COMMANDS
            .iter()
            .any(|c| command == *c || command.starts_with(&format!("{c} ")));
        allowed && !SHIP_DENIED.iter().any(|p| glob(p, command))
    }

    #[test]
    fn the_ship_policy_stops_merges_however_they_are_spelled() {
        for denied in [
            "gh pr merge 1",
            "gh pr -R o/r merge 1",
            "gh pr --repo=o/r merge 1 --squash",
            "gh pr close 1",
            "gh pr ready 1",
            "gh pr edit 1 --base main",
            "gh pr comment 1 -b hi",
            "GH_REPO=o/r gh pr merge 1",
            "/opt/homebrew/bin/gh pr merge 1",
            "gh run -R o/r cancel 1",
            "gh run rerun 1",
            "gh issue close 1",
            "gh api -XPUT repos/o/r/pulls/1/merge",
            "gh api repos/o/r/pulls/1/merge -X PUT",
            "gh api repos/o/r/pulls/1/merge --method=PUT",
            "gh api repos/o/r/pulls/1/merge '-X' PUT",
            "gh api repos/o/r/issues -f title=x",
            "gh api graphql -F query=@q",
            "gh alias set m 'pr merge'",
            "git -c alias.x='!gh pr merge 1' x",
            "git -C . -c core.pager=sh log",
            "git config alias.x '!sh'",
            "git grep -Otrue x",
            "git push --receive-pack='sh -c x' origin",
            "git rebase -x 'gh pr merge 1' main",
            "sh -c 'gh pr merge 1'",
        ] {
            assert!(!ship_may_run(denied), "{denied}");
        }
    }

    /// The push rules reach each harness that restricts commands: Claude
    /// Code as `Bash(…)` deny rules (none ending in `:*`, which it would
    /// read as a prefix rule), OpenCode as `deny` entries after the allows
    /// (its last matching rule wins). Codex restricts no commands, only
    /// what its sandbox lets them touch.
    #[test]
    fn push_rules_are_rendered_for_every_harness_that_restricts_commands() {
        let claude = ClaudeCode.gate_flags(GateRole::Ship);
        let opencode = opencode_gate_agent(GateRole::Ship).config();
        let bash = opencode
            .pointer("/agent/raum-gate-ship/permission/bash")
            .and_then(Value::as_object)
            .expect("bash rules");
        let keys: Vec<&String> = bash.keys().collect();
        let push_allowed = keys.iter().position(|k| *k == "git push*").unwrap();
        for pattern in SHIP_DENIED.iter().filter(|p| p.starts_with("git push")) {
            assert!(!pattern.ends_with(":*"), "{pattern}");
            let rule = format!("Bash({})", pattern.replace('"', "\\\""));
            assert!(claude.contains(&rule), "claude: {rule}");
            assert_eq!(bash[*pattern], "deny", "opencode: {pattern}");
            let at = keys.iter().position(|k| k == pattern).unwrap();
            assert!(at > push_allowed, "opencode: {pattern} before the allow");
        }
        assert!(!Codex.gate_flags(GateRole::Ship).contains("git push"));
    }

    /// No force, no delete, nothing pushed to the default branch, however
    /// it is spelled on one line; ordinary pushes of a feature branch pass.
    #[test]
    fn the_ship_policy_stops_force_deletes_and_default_branch_pushes() {
        for denied in [
            "git push --force",
            "git push -f origin fix",
            "git push origin fix -f",
            "git push origin fix '-f'",
            "git push -fu origin fix",
            "git push -uf origin fix",
            "git push --force-with-lease origin fix",
            "git push --force-with-lease=fix:abc origin fix",
            "git push --force-if-includes origin fix",
            "git push origin +fix",
            "git push origin +HEAD:fix",
            "git push origin '+fix'",
            "git push --mirror",
            "git push --all origin",
            "git push --prune origin",
            "git push --delete origin fix",
            "git push origin --delete fix",
            "git push -d origin fix",
            "git push origin :fix",
            "git push origin ':fix'",
            "git push origin main",
            "git push origin main --dry-run",
            "git push origin HEAD:main",
            "git push origin HEAD:refs/heads/main",
            "git push origin fix:main",
            "git push origin 'HEAD:main'",
            "git push origin \"main\"",
            "git push -u origin master",
            "git push origin HEAD:refs/heads/master",
            // Options before the subcommand are no allowed command at all.
            "git -c push.default=current push origin main",
            "git -C . push --force",
            "git -c alias.p=push p -f",
        ] {
            assert!(!ship_may_run(denied), "{denied}");
        }
        for allowed in [
            "git push",
            "git push origin fix",
            "git push -u origin fix/main-menu",
            "git push origin HEAD",
            "git push origin HEAD:fix",
            "git push origin maintenance",
            "git push --dry-run origin fix",
            "git push --follow-tags origin fix",
            "git push --set-upstream origin raum/doppel-fix",
        ] {
            assert!(ship_may_run(allowed), "{allowed}");
        }
        for allowed in [
            "gh pr view 1 --json mergeable",
            "gh pr view 1 --repo o/r",
            "gh pr diff 1",
            "gh pr checks 1",
            "gh run view 42 --log-failed",
            "gh api repos/o/r/pulls/1 --jq .mergeable",
            "gh api repos/o/my-fork/pulls",
            "git fetch origin main",
            "git commit -m fix",
            "git push",
        ] {
            assert!(ship_may_run(allowed), "{allowed}");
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
                HeadlessMode::Research { web: true },
                HeadlessMode::Research { web: false },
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

    /// Plan 70 A7 as the owner revised it on 2026-12-07: research doppel
    /// starts on its own has the web by default on every harness, and the
    /// developer's opt-out (`research_web = false`) takes every web tool
    /// away from it (Claude Code: neither offered nor allowed, and refused
    /// besides; Codex: no `--search`; OpenCode: neither `webfetch` nor
    /// `websearch`). One the developer clicked keeps the web either way.
    #[test]
    fn research_on_its_own_has_the_web_unless_switched_off_on_every_harness() {
        use crate::config::DoppelConfig;
        use crate::doppel::headless::research_web;
        const WEB: [&str; 5] = ["WebSearch", "WebFetch", "--search", "websearch", "webfetch"];
        const DENY: &str = "--disallowedTools";
        let default = DoppelConfig::default();
        let opted_out = DoppelConfig {
            research_web: false,
            ..DoppelConfig::default()
        };
        // (clicked, config) → web.
        assert!(research_web(false, &default), "on its own: web by default");
        assert!(!research_web(false, &opted_out), "on its own: the opt-out");
        assert!(research_web(true, &default) && research_web(true, &opted_out));
        for h in HARNESSES {
            let spec = |clicked, cfg: &DoppelConfig| {
                h.spec(&RunRequest {
                    mode: HeadlessMode::Research {
                        web: research_web(clicked, cfg),
                    },
                    model: None,
                    system_prompt: "SYS",
                    prompt: "PROMPT",
                    project_root: Path::new("/repo"),
                    scratch: Path::new("/state/doppel/p"),
                })
            };
            // What the run may use: everything handed to the harness but
            // the value of a deny list.
            let offered = |mut s: HeadlessSpec| {
                let denies = s.args.iter().position(|a| a == DENY).map(|i| i + 1);
                let denied = denies.map(|i| s.args.remove(i)).unwrap_or_default();
                (format!("{s:?}"), denied)
            };
            let has_web = |s: &str| WEB.iter().any(|w| s.contains(w));
            // On its own, by default: the web.
            let (own, _) = offered(spec(false, &default));
            assert!(
                has_web(&own),
                "{:?} own research lost the web: {own}",
                h.kind()
            );
            // On its own, switched off: no web tool offered, and a deny
            // list, where there is one, names both.
            let (off, denied) = offered(spec(false, &opted_out));
            for w in WEB {
                assert!(
                    !off.contains(w),
                    "{:?} opted out offers {w}: {off}",
                    h.kind()
                );
            }
            if !denied.is_empty() {
                assert!(
                    denied.contains("WebSearch") && denied.contains("WebFetch"),
                    "{:?}: {denied}",
                    h.kind()
                );
            }
            // Clicked: the web, whatever the opt-out says.
            for cfg in [&default, &opted_out] {
                let (clicked, _) = offered(spec(true, cfg));
                assert!(
                    has_web(&clicked),
                    "{:?} clicked research lost the web: {clicked}",
                    h.kind()
                );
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
    fn extract_object_takes_the_last_whole_object() {
        let text = r#"Here: {"a":{"b":1}} and then ```json
{"decision":"wait","summary":"s"}
``` done {"#;
        assert_eq!(
            extract_object(text),
            Some(serde_json::json!({"decision": "wait", "summary": "s"}))
        );
        // An object inside another is part of it, not an answer of its own.
        assert_eq!(
            extract_object(r#"{"outer":{"inner":true}}"#),
            Some(serde_json::json!({"outer": {"inner": true}}))
        );
        assert_eq!(extract_object("no json [1, 2]"), None);
    }

    #[test]
    fn extract_ops_takes_the_last_object_and_skips_unrelated_json() {
        let text = r#"{"x":1} first {"ops":[{"op":"add"}]} then {"ops":[]} end {"#;
        assert_eq!(extract_ops(text), Some(DoppelOps::default()));
        assert_eq!(extract_ops("no json here"), None);
        assert_eq!(extract_ops(r#"{"ops":"nope"}"#), None);
    }

    #[test]
    fn worker_git_dirs_leave_out_config_and_hooks() {
        let common = Path::new("/repo/.git");
        let dirs = worker_git_dirs(common, Path::new("/repo/.git/worktrees/fix-1"));
        assert_eq!(
            dirs,
            [
                "/repo/.git/objects",
                "/repo/.git/refs",
                "/repo/.git/logs",
                "/repo/.git/worktrees/fix-1",
            ]
        );
        for dir in &dirs {
            assert!(
                !dir.ends_with("/config") && !dir.contains("/hooks") && dir != "/repo/.git",
                "{dir}"
            );
        }
        // A main checkout's git dir is the shared one: never given whole.
        assert_eq!(worker_git_dirs(common, common).len(), 3);
        // Nor a git dir that is not one of this repository's worktrees.
        assert_eq!(
            worker_git_dirs(common, Path::new("/elsewhere/.git")).len(),
            3
        );
    }

    #[test]
    fn fix_harness_falls_back_to_another_installed_isolated_harness() {
        let isolated: Vec<AgentKind> = HARNESSES
            .iter()
            .filter(|h| h.capabilities().isolated_worker)
            .map(|h| h.kind())
            .collect();
        let others: Vec<AgentKind> = HARNESSES
            .iter()
            .filter(|h| !h.capabilities().isolated_worker)
            .map(|h| h.kind())
            .collect();
        let all: Vec<AgentKind> = HARNESSES.iter().map(|h| h.kind()).collect();
        let kind = |h: Option<&'static dyn HeadlessHarness>| h.map(|h| h.kind());
        for &own in &isolated {
            // The project's own harness when it can be kept from pushing.
            assert_eq!(kind(fix_harness(Some(own), &all)), Some(own));
            // Not when it is not installed.
            let without: Vec<AgentKind> = all.iter().copied().filter(|k| *k != own).collect();
            assert_ne!(kind(fix_harness(Some(own), &without)), Some(own));
        }
        for &own in &others {
            // Another installed one that can, in the registry's order.
            assert_eq!(
                kind(fix_harness(Some(own), &all)),
                isolated.first().copied()
            );
            // None at all: the brief goes to the developer.
            assert_eq!(kind(fix_harness(Some(own), &others)), None);
        }
        assert_eq!(kind(fix_harness(None, &[])), None);
        // Whatever is chosen can run a worker.
        for project in all.iter().copied().map(Some).chain([None]) {
            if let Some(h) = fix_harness(project, &all) {
                assert!(h.capabilities().isolated_worker);
                assert!(h.worker_flags(Path::new("/w"), &[]).is_some());
            }
        }
    }

    /// A harness that says it can run an isolated worker gives worker flags,
    /// and only such a harness does.
    #[test]
    fn worker_flags_follow_the_capability() {
        for h in HARNESSES {
            assert_eq!(
                h.worker_flags(Path::new("/w"), &["/repo/.git/objects".into()])
                    .is_some(),
                h.capabilities().isolated_worker,
                "{:?}",
                h.kind()
            );
        }
    }

    /// Every harness says which project files it reads as instructions and
    /// where the developer's own file is; none of them is a private local
    /// file or a path outside the project.
    #[test]
    fn every_harness_names_its_instruction_files() {
        let home = Path::new("/home/dev");
        for h in HARNESSES {
            let tiers = h.project_instruction_files();
            assert!(
                !tiers.is_empty() && tiers.iter().all(|t| !t.is_empty()),
                "{:?}",
                h.kind()
            );
            for name in tiers.iter().flat_map(|t| t.iter()) {
                assert!(
                    Path::new(name).extension().is_some_and(|e| e == "md"),
                    "{name}"
                );
                assert!(!name.starts_with('/') && !name.contains(".."), "{name}");
                assert!(!name.contains("local"), "{name}");
            }
            let user = h.user_instruction_file(home).expect("a user file");
            assert!(user.extension().is_some_and(|e| e == "md"), "{user:?}");
        }
        // Every harness in raum reads AGENTS.md somewhere, so a new file is
        // read by all of them.
        assert!(HARNESSES.iter().all(|h| {
            h.project_instruction_files()
                .iter()
                .any(|t| t.contains(&"AGENTS.md"))
        }));
    }
}
