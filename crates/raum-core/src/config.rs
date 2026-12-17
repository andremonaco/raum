//! TOML-backed config types. Filled out by §2.1; consumed everywhere.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use toml::Value;

use crate::agent::{AgentKind, AgentState};
use crate::harness::launch::ModelOverride;
use crate::provenance::PromptAuthor;
use crate::usage::UsageConfig;

pub const DEFAULT_PATH_PATTERN: &str = "{parent-dir}/{base-folder}-worktrees/{branch-slug}";
/// Pattern for the `Nested` strategy — worktrees live inside the project at
/// `<root>/.raum/<branch>`. The backend auto-`.gitignore`s `.raum/` when this
/// shape is detected (see `target_is_inside_raum_dir`).
pub const NESTED_PATH_PATTERN: &str = "{repo-root}/.raum/{branch-slug}";
/// Pattern for the `SiblingGroup` strategy — alias of `DEFAULT_PATH_PATTERN`,
/// kept as a separate name so call sites that mean "the sibling preset"
/// don't read as "whatever the default happens to be".
pub const SIBLING_GROUP_PATH_PATTERN: &str = DEFAULT_PATH_PATTERN;
pub const DEFAULT_MULTIPLEXER: &str = "tmux";
/// Silence fallback threshold. Applied to every live session as the
/// backstop for `Working -> Idle` when a deterministic turn-end signal
/// is missed. The value is deliberately generous so a silent think
/// doesn't get flipped to Idle too early.
pub const DEFAULT_SILENCE_THRESHOLD_MS: u64 = 10_000;
/// tmux `history-limit` of every raum session: the deepest history a native
/// terminal can load back from tmux (contract 8).
pub const TMUX_HISTORY_LIMIT: u32 = 100_000;

/// User-global `config.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    // Primitives first — TOML requires all leaf values at a given depth to be
    // emitted before any nested tables.
    pub onboarded: bool,
    pub multiplexer: String,
    // Nested tables follow.
    #[serde(rename = "worktreeConfig")]
    pub worktree_config: WorktreeConfig,
    pub appearance: AppearanceConfig,
    pub notifications: NotificationsConfig,
    pub sidebar: SidebarConfig,
    pub keybindings: Keybindings,
    pub harnesses: HarnessesConfig,
    pub updater: UpdaterConfig,
    pub projects: ProjectsConfig,
    pub terminals: TerminalsConfig,
    #[serde(skip_serializing_if = "CommitConfig::is_default")]
    pub commit: CommitConfig,
    /// Read key by key ([`lenient_doppel`]): a hand-edited typo here must not
    /// make the whole `config.toml` unreadable (and quarantined).
    #[serde(
        skip_serializing_if = "DoppelConfig::is_default",
        deserialize_with = "lenient_doppel"
    )]
    pub doppel: DoppelConfig,
    /// `[usage]` — harness usage budgets and price overrides.
    #[serde(skip_serializing_if = "UsageConfig::is_default")]
    pub usage: UsageConfig,
    /// Catch-all for forward-compatible keys so unknown user-added settings
    /// survive a round-trip. Logged at INFO by the store when populated.
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    pub unknown: BTreeMap<String, Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            onboarded: false,
            multiplexer: DEFAULT_MULTIPLEXER.to_string(),
            worktree_config: WorktreeConfig::default(),
            appearance: AppearanceConfig::default(),
            notifications: NotificationsConfig::default(),
            sidebar: SidebarConfig::default(),
            keybindings: Keybindings::default(),
            harnesses: HarnessesConfig::default(),
            updater: UpdaterConfig::default(),
            projects: ProjectsConfig::default(),
            terminals: TerminalsConfig::default(),
            commit: CommitConfig::default(),
            doppel: DoppelConfig::default(),
            usage: UsageConfig::default(),
            unknown: BTreeMap::new(),
        }
    }
}

/// Sidebar "Commit & push" button. `harness = None` means "first installed
/// harness in raum's preference order" (resolved by the frontend, which owns
/// the install probe). Per-harness `ModelOverride`s replace the frontend's
/// built-in cheap tier (haiku low / gpt-5.6-luna low); `None` keeps it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommitConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<AgentKind>,
    #[serde(rename = "claude-code", skip_serializing_if = "Option::is_none")]
    pub claude_code: Option<ModelOverride>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex: Option<ModelOverride>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opencode: Option<ModelOverride>,
}

impl CommitConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Set (or clear with `None`) the model override for `kind`. Shell has
    /// no commit role and is ignored.
    pub fn set_model(&mut self, kind: AgentKind, model: Option<ModelOverride>) {
        match kind {
            AgentKind::ClaudeCode => self.claude_code = model,
            AgentKind::Codex => self.codex = model,
            AgentKind::OpenCode => self.opencode = model,
            AgentKind::Shell => {}
        }
    }
}

pub const DEFAULT_DOPPEL_MAX_OPEN: u32 = 5;
pub const DEFAULT_DOPPEL_QUIET_SECS: u32 = 45;
/// Background looks per day across all projects. A look costs about a
/// cent; a project with more going on (a focus, a commitment, recent work)
/// gets more of them.
pub const DEFAULT_DOPPEL_DAILY_RUN_CAP: u32 = 96;
pub const DEFAULT_DOPPEL_DAILY_STRONG_CAP: u32 = 6;
pub const DEFAULT_DOPPEL_HEARTBEAT_MINUTES: u32 = 30;
/// The timed "ideas" look is off by default: proactive research is the
/// scouts' job and follows a project's situation, not a calendar.
pub const DEFAULT_DOPPEL_IDEAS_DAYS: u32 = 0;
pub const DEFAULT_DOPPEL_DAILY_SCOUT_CAP: u32 = 12;

/// How much doppel may do on its own for one capability. Ordered from least
/// to most (`Off < Ask < Auto`), which is what "may only lower" compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Autonomy {
    /// Never.
    Off,
    /// Offer it; the user clicks.
    #[default]
    Ask,
    /// Do it without asking (within the daily budget).
    Auto,
}

/// Which Dependabot pull requests doppel may merge by itself once every
/// check is green. Ordered from least to most (`Off < Patch < Minor`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DependabotMerge {
    #[default]
    Off,
    /// Patch bumps only (`1.2.3 → 1.2.4`).
    Patch,
    /// Patch and minor bumps (`1.2.3 → 1.3.0`).
    Minor,
}

/// How much doppel takes off the developer's hands in one stage of their
/// work, as its one-time setup asks it. Ordered from least to most
/// (`Tell < Prepare < Handle < Merge`), which is what "may only lower"
/// compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Watch, check what it finds, and tell the developer when something
    /// needs them. Nothing that uses the stronger model or changes code
    /// starts without their click.
    #[default]
    Tell,
    /// Investigate and prepare the fix, the answer or the release; the
    /// developer makes the call.
    Prepare,
    /// Do it up to a pull request, inside what doppel never does: push
    /// doppel's own fix and open the pull request. The developer merges it.
    Handle,
    /// Handle it, and merge what doppel made once its checks pass: a small
    /// fix that changes nothing that always asks, and Dependabot updates in
    /// the merge range. Only where a stage can be merged
    /// ([`WorkStage::can_be_merged`]).
    Merge,
}

impl Level {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tell => "tell",
            Self::Prepare => "prepare",
            Self::Handle => "handle",
            Self::Merge => "merge",
        }
    }

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        [Self::Tell, Self::Prepare, Self::Handle, Self::Merge]
            .into_iter()
            .find(|l| l.as_str() == word)
    }
}

/// A stage of the developer's work, from a request to production: what the
/// setup asks about, one level each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkStage {
    /// Issues and requests from people.
    Plan,
    /// What agents finish in their sessions.
    Build,
    /// Pull requests waiting on someone.
    Review,
    /// Checks and CI.
    Test,
    /// Versions, changelogs, tags.
    Release,
    /// Getting it to where it runs.
    Deploy,
    /// Production: errors, health, logs.
    Operate,
    /// Dependencies and security alerts.
    Maintain,
}

impl WorkStage {
    pub const ALL: [Self; 8] = [
        Self::Plan,
        Self::Build,
        Self::Review,
        Self::Test,
        Self::Release,
        Self::Deploy,
        Self::Operate,
        Self::Maintain,
    ];

    /// Whether doppel may do work in this stage end to end. Requests and
    /// reviews are other people's words, and deploying is production: at
    /// most it prepares them, whatever their level says.
    #[must_use]
    pub fn can_be_handled(self) -> bool {
        !matches!(self, Self::Plan | Self::Review | Self::Deploy)
    }

    /// Whether doppel may merge its own work in this stage: what sessions
    /// leave, checks and dependency updates, where a merge only lands code.
    /// A merge for releases or production can cut a release or deploy: at
    /// most it opens the pull request there.
    #[must_use]
    pub fn can_be_merged(self) -> bool {
        matches!(self, Self::Build | Self::Test | Self::Maintain)
    }

    /// The highest level this stage takes: a higher one set for it counts
    /// as this one.
    #[must_use]
    pub fn most(self) -> Level {
        if !self.can_be_handled() {
            Level::Prepare
        } else if !self.can_be_merged() {
            Level::Handle
        } else {
            Level::Merge
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Build => "build",
            Self::Review => "review",
            Self::Test => "test",
            Self::Release => "release",
            Self::Deploy => "deploy",
            Self::Operate => "operate",
            Self::Maintain => "maintain",
        }
    }

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == word)
    }

    /// The work in it, as a sentence names it ("I handle releases").
    #[must_use]
    pub fn work(self) -> &'static str {
        match self {
            Self::Plan => "requests and issues",
            Self::Build => "what your sessions leave",
            Self::Review => "reviews",
            Self::Test => "checks and CI",
            Self::Release => "releases",
            Self::Deploy => "deploys",
            Self::Operate => "production",
            Self::Maintain => "dependencies and security alerts",
        }
    }

    /// Words that name it in a message, lowercase: a whole word (a plural
    /// "s" allowed), or with a trailing `*` any word starting so. A chat
    /// message changes a stage only when its own words name it: the model
    /// reading it classifies, it does not decide what was said.
    #[must_use]
    pub fn named_by(self) -> &'static [&'static str] {
        match self {
            Self::Plan => &["plan*", "issue", "request", "triag*", "ticket"],
            Self::Build => &["build*", "session", "agent", "loose end"],
            Self::Review => &["review*", "pull request", "pr"],
            Self::Test => &["test*", "check", "ci", "pipeline", "lint*"],
            Self::Release => &["release", "releasing", "version*", "changelog", "tag"],
            Self::Deploy => &["deploy*", "rollout", "roll out"],
            Self::Operate => &[
                "operat*",
                "production",
                "prod",
                "log",
                "logging",
                "error",
                "incident",
                "monitor*",
                "outage",
            ],
            Self::Maintain => &[
                "maint*",
                "dependenc*",
                "dependabot",
                "update",
                "upgrade",
                "security",
                "alert",
                "vulnerab*",
                "package",
                "cve",
            ],
        }
    }

    /// Whether `message` names this stage ([`Self::named_by`]).
    #[must_use]
    pub fn named_in(self, message: &str) -> bool {
        let text = message.to_lowercase();
        let boundary = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        self.named_by().iter().any(|entry| {
            let (word, prefix) = entry
                .strip_suffix('*')
                .map_or((*entry, false), |w| (w, true));
            text.match_indices(word).any(|(at, _)| {
                let rest = &text[at + word.len()..];
                let mut after = rest.chars();
                let ends = prefix
                    || boundary(after.clone().next())
                    || (after.next() == Some('s') && boundary(after.next()));
                boundary(text[..at].chars().next_back()) && ends
            })
        })
    }
}

/// `[doppel.lifecycle]`: how much doppel does in each stage of the
/// developer's work, from the one-time setup or what they said in the chat
/// since. Without it, the older switches (`research`, `fix`, `observe`,
/// `auto_merge_dependabot`) decide alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lifecycle {
    pub plan: Level,
    pub build: Level,
    pub review: Level,
    pub test: Level,
    pub release: Level,
    pub deploy: Level,
    pub operate: Level,
    pub maintain: Level,
}

impl Default for Lifecycle {
    /// What the setup suggests: work that ends in a pull request whose checks
    /// say whether it holds (what sessions leave, CI) is handled up to the
    /// pull request, and dependency updates are merged; what needs the
    /// developer's judgment (requests, reviews, releases, production) is
    /// prepared; deploying is only watched.
    fn default() -> Self {
        Self {
            plan: Level::Prepare,
            build: Level::Handle,
            review: Level::Prepare,
            test: Level::Handle,
            release: Level::Prepare,
            deploy: Level::Tell,
            operate: Level::Prepare,
            maintain: Level::Merge,
        }
    }
}

impl Lifecycle {
    #[must_use]
    pub fn level(&self, stage: WorkStage) -> Level {
        match stage {
            WorkStage::Plan => self.plan,
            WorkStage::Build => self.build,
            WorkStage::Review => self.review,
            WorkStage::Test => self.test,
            WorkStage::Release => self.release,
            WorkStage::Deploy => self.deploy,
            WorkStage::Operate => self.operate,
            WorkStage::Maintain => self.maintain,
        }
    }

    pub fn set(&mut self, stage: WorkStage, level: Level) {
        *match stage {
            WorkStage::Plan => &mut self.plan,
            WorkStage::Build => &mut self.build,
            WorkStage::Review => &mut self.review,
            WorkStage::Test => &mut self.test,
            WorkStage::Release => &mut self.release,
            WorkStage::Deploy => &mut self.deploy,
            WorkStage::Operate => &mut self.operate,
            WorkStage::Maintain => &mut self.maintain,
        } = level;
    }

    /// The levels the older switches amount to, for a project whose own file
    /// sets a stage before the setup ran: nothing pushes or merges on its own
    /// unless a switch already let it.
    #[must_use]
    pub fn of_switches(cfg: &DoppelConfig) -> Self {
        let work = if cfg.fix == Autonomy::Auto || cfg.research == Autonomy::Auto {
            Level::Prepare
        } else {
            Level::Tell
        };
        let reads = if cfg.research == Autonomy::Auto {
            Level::Prepare
        } else {
            Level::Tell
        };
        Self {
            plan: reads,
            build: work,
            review: reads,
            test: work,
            release: work,
            deploy: Level::Tell,
            operate: if cfg.observe == Autonomy::Auto {
                Level::Prepare
            } else {
                Level::Tell
            },
            maintain: if cfg.auto_merge_dependabot == DependabotMerge::Off {
                work
            } else {
                Level::Merge
            },
        }
    }
}

/// `[doppel.lifecycle]` in a project's own file or its `.raum.toml`: the
/// stages it sets, the rest inherit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LifecycleOverlay {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub plan: Option<Level>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub build: Option<Level>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub review: Option<Level>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub test: Option<Level>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub release: Option<Level>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub deploy: Option<Level>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub operate: Option<Level>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub maintain: Option<Level>,
}

impl LifecycleOverlay {
    #[must_use]
    pub fn level(&self, stage: WorkStage) -> Option<Level> {
        match stage {
            WorkStage::Plan => self.plan,
            WorkStage::Build => self.build,
            WorkStage::Review => self.review,
            WorkStage::Test => self.test,
            WorkStage::Release => self.release,
            WorkStage::Deploy => self.deploy,
            WorkStage::Operate => self.operate,
            WorkStage::Maintain => self.maintain,
        }
    }

    /// Set `stage` here, or with `None` let it inherit.
    pub fn set(&mut self, stage: WorkStage, level: Option<Level>) {
        *match stage {
            WorkStage::Plan => &mut self.plan,
            WorkStage::Build => &mut self.build,
            WorkStage::Review => &mut self.review,
            WorkStage::Test => &mut self.test,
            WorkStage::Release => &mut self.release,
            WorkStage::Deploy => &mut self.deploy,
            WorkStage::Operate => &mut self.operate,
            WorkStage::Maintain => &mut self.maintain,
        } = level;
    }
}

/// The stronger agent doppel dispatches for research and fixes. Unset
/// `harness` = the triage harness; unset `model` = that harness's own
/// default model (whatever the user normally works with).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DoppelStrongConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<AgentKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl DoppelStrongConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn model_override(&self) -> Option<ModelOverride> {
        let model = self
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())?;
        Some(ModelOverride {
            model: model.to_string(),
            effort: self.effort.clone(),
        })
    }
}

/// doppel — the developer's second self: a background agent per project
/// that watches sessions and connected services, keeps a ledger of what
/// nobody is handling, answers in its own thread and may dispatch stronger
/// agents (see `crate::doppel`). Off until the user switches it on (opt-in):
/// it spends harness quota, and the UI says so where the switch is.
///
/// `harness = None` means "the project's `[agent_defaults] default`, else the
/// first installed harness". Per-harness `ModelOverride`s replace the built-in
/// cheap triage tier (`doppel::default_observer_model`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DoppelConfig {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<AgentKind>,
    #[serde(rename = "claude-code", skip_serializing_if = "Option::is_none")]
    pub claude_code: Option<ModelOverride>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex: Option<ModelOverride>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opencode: Option<ModelOverride>,
    /// Maximum live items per project. A new item must fit under this.
    pub max_open: u32,
    /// Seconds of quiet after a session finishes before doppel looks.
    pub quiet_secs: u32,
    /// Triage looks per rolling 24 h across all projects, split equally
    /// between the projects doppel is on for (`doppel::tempo::project_share`).
    pub daily_run_cap: u32,
    /// Stronger-agent (research) runs per project per rolling 24 h.
    pub daily_strong_cap: u32,
    /// Cheap online research scouts per rolling 24 h, across all projects.
    /// `0` switches dependency scouting off.
    pub daily_scout_cap: u32,
    /// doppel backs off when this much of the user's plan is used (percent
    /// of the fullest window, as the harness itself reports it): above it,
    /// only urgent things and what the user asks for run. `0` = never back
    /// off.
    pub plan_ceiling_percent: u32,
    /// What doppel may spend per rolling 24 h across all projects, in US
    /// cents, counted from the cost its runs and the sessions it started
    /// report. Once spent, nothing it starts on its own runs; what the user
    /// asks for still does. `0` = no limit.
    pub daily_budget_cents: u32,
    /// Minutes between heartbeats (watches) per project. `0` = no heartbeat;
    /// doppel then only looks after finished turns.
    pub heartbeat_minutes: u32,
    /// Without a focus: days between explorations for general ideas
    /// (`doppel::duty::evolve`), only with `research = "auto"`. `0` = never.
    /// A focus sets its own cadence.
    pub ideas_days: u32,
    /// May doppel dispatch a read-only investigation by the stronger agent?
    pub research: Autonomy,
    /// May an investigation doppel starts on its own search and read the
    /// web? `true` (the default): yes, on every harness; its report then
    /// counts as outside text (no fix starts from it on its own). `false`:
    /// it reads only the project. One the
    /// developer clicks always may. A chat message can switch it off, never
    /// on; a committed `.raum.toml` likewise.
    pub research_web: bool,
    /// May doppel dispatch the stronger agent to change code in a worktree?
    pub fix: Autonomy,
    /// May doppel run the read-only probes it proposes against the
    /// project's infrastructure? `ask` = each probe waits for one click.
    pub observe: Autonomy,
    /// May doppel merge green Dependabot pull requests?
    pub auto_merge_dependabot: DependabotMerge,
    /// How much doppel does in each stage of the work, once the setup ran.
    /// Each stage's level caps what the switches above allow there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<Lifecycle>,
    /// Standing instructions that apply to every project.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub instructions: Vec<String>,
    /// Outside-written instructions from the committed overlay.
    #[serde(skip)]
    pub repo_instructions: Vec<String>,
    /// Watches switched off in every project: built-in names, or the ids of
    /// custom watches and routines (`doppel::sources::is_source_id`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub muted: Vec<String>,
    #[serde(skip_serializing_if = "DoppelStrongConfig::is_default")]
    pub strong: DoppelStrongConfig,
    /// Paused by a project's `[doppel] paused`. Never read from or written
    /// to `config.toml`: only [`resolve_doppel_config`] sets it.
    #[serde(skip)]
    pub paused: bool,
    /// Watches the user declared (`[[doppel.watches]]`).
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_vec"
    )]
    pub watches: Vec<CustomWatch>,
    /// Plain-language routines on a schedule (`[[doppel.routines]]`).
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_vec"
    )]
    pub routines: Vec<DoppelRoutine>,
    /// OS banner when something urgent (a risk, or a card in review, ship
    /// or operate) arrives while raum is in the background. Also needs
    /// `[notifications] notify_banner_enabled`.
    pub banners: bool,
}

impl Default for DoppelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            harness: None,
            claude_code: None,
            codex: None,
            opencode: None,
            max_open: DEFAULT_DOPPEL_MAX_OPEN,
            quiet_secs: DEFAULT_DOPPEL_QUIET_SECS,
            daily_run_cap: DEFAULT_DOPPEL_DAILY_RUN_CAP,
            daily_strong_cap: DEFAULT_DOPPEL_DAILY_STRONG_CAP,
            daily_scout_cap: DEFAULT_DOPPEL_DAILY_SCOUT_CAP,
            heartbeat_minutes: DEFAULT_DOPPEL_HEARTBEAT_MINUTES,
            plan_ceiling_percent: 85,
            daily_budget_cents: 0,
            ideas_days: DEFAULT_DOPPEL_IDEAS_DAYS,
            // Everything that spends the stronger model waits for a click
            // unless the user lets it: switching doppel on is not consent to
            // everything it could do.
            research: Autonomy::Ask,
            // Research doppel starts on its own reads the web too, unless
            // the developer takes that back (owner's decision, 2026-12-07).
            research_web: true,
            fix: Autonomy::Ask,
            observe: Autonomy::Ask,
            auto_merge_dependabot: DependabotMerge::Off,
            lifecycle: None,
            instructions: Vec::new(),
            repo_instructions: Vec::new(),
            muted: Vec::new(),
            strong: DoppelStrongConfig::default(),
            paused: false,
            watches: Vec::new(),
            routines: Vec::new(),
            banners: true,
        }
    }
}

impl DoppelConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// User-pinned triage model for `kind`, if any.
    pub fn model_for(&self, kind: AgentKind) -> Option<&ModelOverride> {
        match kind {
            AgentKind::ClaudeCode => self.claude_code.as_ref(),
            AgentKind::Codex => self.codex.as_ref(),
            AgentKind::OpenCode => self.opencode.as_ref(),
            AgentKind::Shell => None,
        }
    }

    pub fn set_model(&mut self, kind: AgentKind, model: Option<ModelOverride>) {
        match kind {
            AgentKind::ClaudeCode => self.claude_code = model,
            AgentKind::Codex => self.codex = model,
            AgentKind::OpenCode => self.opencode = model,
            AgentKind::Shell => {}
        }
    }

    /// `watch` is switched off for every project.
    pub fn is_muted(&self, watch: &str) -> bool {
        self.muted.iter().any(|m| m == watch)
    }

    /// Record an instruction for every project. `watch`, when it names a
    /// source (built-in, custom watch or routine), is switched off
    /// everywhere. Returns whether anything changed.
    pub fn add_global_rule(&mut self, text: &str, watch: Option<&str>) -> bool {
        let text = crate::doppel::redact_text(text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let mut changed = false;
        if let Some(watch) = watch.filter(|w| crate::doppel::sources::is_source_id(w)) {
            if !self.is_muted(watch) {
                self.muted.push(watch.to_string());
                changed = true;
            }
        } else if !text.is_empty()
            && self.instructions.len() < 30
            && !self
                .instructions
                .iter()
                .any(|i| i.eq_ignore_ascii_case(&text))
        {
            self.instructions.push(text.chars().take(240).collect());
            changed = true;
        }
        changed
    }

    /// Drop an instruction for every project: the one with `text` (case
    /// ignored), and the switch-off of `watch`. Returns whether anything
    /// changed.
    pub fn remove_global_rule(&mut self, text: Option<&str>, watch: Option<&str>) -> bool {
        let before = (self.instructions.len(), self.muted.len());
        if let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) {
            self.instructions
                .retain(|i| !i.trim().eq_ignore_ascii_case(text));
        }
        if let Some(watch) = watch.map(str::trim).filter(|w| !w.is_empty()) {
            self.muted.retain(|m| m != watch);
        }
        before != (self.instructions.len(), self.muted.len())
    }
}

/// Which file declared a custom watch or routine. A committed `.raum.toml`
/// is written outside the user's own settings, so what it declares needs
/// their consent to run and taints what a look builds on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceOrigin {
    /// `config.toml` — every project.
    #[default]
    Global,
    /// `projects/<slug>/project.toml` — the user's own, local.
    Project,
    /// `<repo>/.raum.toml` — committed with the code.
    Repo,
}

/// A watch the user declared: one read-only command (checked by
/// `doppel::validate_probe`, run as an argv, never through a shell) polled
/// on the heartbeat. Fields are plain strings and checked when used, so a
/// typo makes this one watch refuse to run instead of the file unreadable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomWatch {
    /// Shown to the user; its id is `custom.<name as a slug>`.
    pub name: String,
    pub command: String,
    /// Minimum minutes between runs. It runs on heartbeats, so never more
    /// often than they come.
    pub every_minutes: u32,
    /// `"failure"`: reported while the command exits non-zero. `"change"`:
    /// reported when its output changes (ages, counters and timestamps
    /// stripped).
    pub report: String,
    /// Lifecycle stage it belongs to (`plan`, `build`, `review`, `ship`,
    /// `operate`).
    pub stage: String,
    /// Whether its output can carry text people outside the project wrote.
    /// Unset means yes. Ignored in `.raum.toml`, where it is always yes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside_written: Option<bool>,
    /// Set by [`resolve_doppel_config`], never read from a file.
    #[serde(skip)]
    pub origin: SourceOrigin,
}

pub const DEFAULT_CUSTOM_WATCH_MINUTES: u32 = 60;

impl Default for CustomWatch {
    fn default() -> Self {
        Self {
            name: String::new(),
            command: String::new(),
            every_minutes: DEFAULT_CUSTOM_WATCH_MINUTES,
            report: "failure".to_string(),
            stage: "operate".to_string(),
            outside_written: None,
            origin: SourceOrigin::Global,
        }
    }
}

/// A routine: "every weekday at 9: check X". When due it becomes a report
/// for the next look, so it spends a look like any other report. The
/// schedule is parsed when used (`doppel::routines::Schedule`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DoppelRoutine {
    /// Shown to the user; its id is `routine.<name as a slug>`.
    pub name: String,
    /// `"every 6 hours"`, `"every 2 days"`, `"daily at 9"`,
    /// `"weekdays at 9:30"`, `"mondays at 17"`.
    pub schedule: String,
    /// What doppel is asked to do when it is due.
    pub instruction: String,
    /// Lifecycle stage a card it leads to sits in; empty means `plan`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stage: String,
    /// Set by [`resolve_doppel_config`], never read from a file.
    #[serde(skip)]
    pub origin: SourceOrigin,
}

/// `[doppel]` in a project's `project.toml` (local) or `.raum.toml`
/// (committed): overrides of the global `[doppel]` for one project. Unset
/// keys inherit. Every key is read leniently: a value that does not fit is
/// ignored with a warning instead of making the file unreadable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DoppelOverlay {
    /// `false` switches doppel off for this project. It cannot switch it on
    /// when it is off globally.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub paused: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub harness: Option<AgentKind>,
    #[serde(
        rename = "claude-code",
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub claude_code: Option<ModelOverride>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub codex: Option<ModelOverride>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub opencode: Option<ModelOverride>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub max_open: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub quiet_secs: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub heartbeat_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub ideas_days: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub daily_strong_cap: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub research: Option<Autonomy>,
    /// `false`: research doppel starts on its own here reads only the
    /// project. A committed file may only switch it off.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub research_web: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub fix: Option<Autonomy>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub observe: Option<Autonomy>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub auto_merge_dependabot: Option<DependabotMerge>,
    /// Stages this project sets for itself (from the chat: "handle releases
    /// in raum"). A committed file may only lower one.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub lifecycle: Option<LifecycleOverlay>,
    /// Added to the global instructions.
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_vec"
    )]
    pub instructions: Vec<String>,
    /// Added to the globally muted watches.
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_vec"
    )]
    pub muted: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub strong: Option<DoppelStrongConfig>,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_vec"
    )]
    pub watches: Vec<CustomWatch>,
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_vec"
    )]
    pub routines: Vec<DoppelRoutine>,
}

/// One setting an overlay decided, and which file it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayKey {
    pub key: String,
    pub from: SourceOrigin,
}

/// What a project's overlays did, so the inbox can say where a setting
/// comes from and what a committed file was not allowed to change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayReport {
    /// `project.toml` has a `[doppel]` table.
    pub local: bool,
    /// `.raum.toml` has a `[doppel]` table.
    pub repo: bool,
    /// Settings in force here that an overlay set, with the file.
    pub overridden: Vec<OverlayKey>,
    /// What `.raum.toml` asked for that a committed file may not do: raise
    /// autonomy or a cap, pick harnesses or models, or replace a watch or
    /// routine of the same name.
    pub ignored: Vec<String>,
}

impl OverlayReport {
    fn set(&mut self, key: &str, from: SourceOrigin) {
        self.overridden.retain(|k| k.key != key);
        self.overridden.push(OverlayKey {
            key: key.to_string(),
            from,
        });
    }
}

/// Most instructions a project overlay may add, and their length.
const MAX_OVERLAY_INSTRUCTIONS: usize = 20;
const MAX_INSTRUCTION_CHARS: usize = 240;
/// Most custom watches and routines per project, all files together.
pub const MAX_CUSTOM_WATCHES: usize = 12;
pub const MAX_ROUTINES: usize = 12;

/// The doppel settings in force for one project: the global `[doppel]`,
/// then the project's local `[doppel]` (any key), then the committed one
/// in `.raum.toml`, which may only make doppel do less.
#[must_use]
pub fn effective_doppel_config(
    global: &DoppelConfig,
    local: Option<&DoppelOverlay>,
    repo: Option<&DoppelOverlay>,
) -> DoppelConfig {
    resolve_doppel_config(global, local, repo).0
}

/// [`effective_doppel_config`] plus what each overlay decided.
#[must_use]
pub fn resolve_doppel_config(
    global: &DoppelConfig,
    local: Option<&DoppelOverlay>,
    repo: Option<&DoppelOverlay>,
) -> (DoppelConfig, OverlayReport) {
    let mut cfg = global.clone();
    cfg.paused = false;
    cfg.repo_instructions.clear();
    for watch in &mut cfg.watches {
        watch.origin = SourceOrigin::Global;
    }
    for routine in &mut cfg.routines {
        routine.origin = SourceOrigin::Global;
    }
    let mut report = OverlayReport {
        local: local.is_some(),
        repo: repo.is_some(),
        ..OverlayReport::default()
    };
    if let Some(local) = local {
        apply_local_overlay(&mut cfg, local, &mut report);
    }
    if let Some(repo) = repo {
        apply_repo_overlay(&mut cfg, repo, &mut report);
    }
    cfg.cap_by_lifecycle();
    (cfg, report)
}

impl DoppelConfig {
    /// The level in force for `stage`, once the setup ran: the developer's,
    /// at most what the stage takes ([`WorkStage::most`]).
    #[must_use]
    pub fn level(&self, stage: WorkStage) -> Option<Level> {
        self.lifecycle.map(|l| l.level(stage).min(stage.most()))
    }

    /// May doppel start an investigation on its own for work in `stage`?
    /// Where the developer only wants to be told, it waits for their click.
    #[must_use]
    pub fn research_for(&self, stage: WorkStage) -> Autonomy {
        match self.level(stage) {
            Some(Level::Tell) => self.research.min(Autonomy::Ask),
            _ => self.research,
        }
    }

    /// May doppel start a fix on its own for work in `stage`? Preparing a
    /// fix is committing it in a sandbox. Requests and reviews are other
    /// people's words and deploying is production: there, prepared is an
    /// investigation, and code work waits for a click.
    #[must_use]
    pub fn fix_for(&self, stage: WorkStage) -> Autonomy {
        let cap = match self.level(stage) {
            None => return self.fix,
            Some(_) if !stage.can_be_handled() => Autonomy::Ask,
            Some(Level::Tell) => Autonomy::Ask,
            Some(_) => Autonomy::Auto,
        };
        self.fix.min(cap)
    }

    /// May raum push doppel's own fix for work in `stage` and open its pull
    /// request without asking? Only where the developer said to handle it,
    /// for work that ends in a pull request whose checks say whether it
    /// holds, and only where the fix itself may start on its own.
    #[must_use]
    pub fn pushes_for(&self, stage: WorkStage) -> bool {
        self.level(stage) >= Some(Level::Handle) && self.fix_for(stage) == Autonomy::Auto
    }

    /// May doppel merge the pull request of its own fix for work in
    /// `stage` once its checks pass? Only where the developer said to merge
    /// it, in a stage that can be merged, and where it is pushed unasked.
    #[must_use]
    pub fn merges_for(&self, stage: WorkStage) -> bool {
        self.level(stage) == Some(Level::Merge) && self.pushes_for(stage)
    }

    /// What the stages cap of the switches that are one stage's alone:
    /// probes are production (`operate`), merging Dependabot updates is
    /// maintenance (`maintain`, only when merged).
    fn cap_by_lifecycle(&mut self) {
        let Some(levels) = self.lifecycle else {
            return;
        };
        if levels.operate == Level::Tell {
            self.observe = self.observe.min(Autonomy::Ask);
        }
        if levels.maintain != Level::Merge {
            self.auto_merge_dependabot = DependabotMerge::Off;
        }
    }

    /// Set every stage at once, as the setup does: the levels, and the
    /// switches raised to what they allow (each stage's level then caps
    /// its own). Merging Dependabot updates starts at patch updates;
    /// minor ones only when the developer said so before.
    pub fn set_lifecycle(&mut self, levels: Lifecycle) {
        let any = |pred: &dyn Fn(WorkStage, Level) -> bool| {
            WorkStage::ALL.into_iter().any(|s| pred(s, levels.level(s)))
        };
        self.research = if any(&|_, l| l >= Level::Prepare) {
            Autonomy::Auto
        } else {
            self.research.min(Autonomy::Ask)
        };
        self.fix = if any(&|s, l| l >= Level::Prepare && s.can_be_handled()) {
            Autonomy::Auto
        } else {
            self.fix.min(Autonomy::Ask)
        };
        self.observe = if levels.operate >= Level::Prepare {
            Autonomy::Auto
        } else {
            self.observe.min(Autonomy::Ask)
        };
        self.auto_merge_dependabot = if levels.maintain == Level::Merge {
            self.auto_merge_dependabot.max(DependabotMerge::Patch)
        } else {
            DependabotMerge::Off
        };
        self.lifecycle = Some(levels);
    }

    /// Set the level of one stage, and nothing else, as a chat edit, its
    /// replay and its Undo do. Unlike [`Self::set_lifecycle`] no switch
    /// moves: `research`, `fix`, `observe`, `research_web` and
    /// `auto_merge_dependabot` are grants of their own, which a stage only
    /// caps, so raising a stage never gives one back and lowering one never
    /// takes one away. `None` before the setup ran (there are no levels to
    /// change); otherwise whether the level changed.
    pub fn set_stage(&mut self, stage: WorkStage, level: Level) -> Option<bool> {
        let levels = self.lifecycle.as_mut()?;
        if levels.level(stage) == level {
            return Some(false);
        }
        levels.set(stage, level);
        Some(true)
    }
}

/// The user's own file: every key it sets wins, except that it cannot turn
/// on what the global switch turned off.
fn apply_local_overlay(cfg: &mut DoppelConfig, o: &DoppelOverlay, report: &mut OverlayReport) {
    let from = SourceOrigin::Project;
    macro_rules! take {
        ($($field:ident),*) => {$(
            if let Some(value) = o.$field {
                cfg.$field = value;
                report.set(stringify!($field), from);
            }
        )*};
    }
    take!(
        max_open,
        quiet_secs,
        heartbeat_minutes,
        ideas_days,
        daily_strong_cap,
        research,
        research_web,
        fix,
        observe,
        auto_merge_dependabot
    );
    if let Some(strong) = &o.strong {
        cfg.strong = strong.clone();
        report.set("strong", from);
    }
    if let Some(stages) = &o.lifecycle {
        let mut levels = cfg.lifecycle.unwrap_or_else(|| Lifecycle::of_switches(cfg));
        let mut changed = false;
        for stage in WorkStage::ALL {
            if let Some(level) = stages.level(stage) {
                levels.set(stage, level);
                changed = true;
            }
        }
        if changed {
            cfg.lifecycle = Some(levels);
            report.set("lifecycle", from);
        }
    }
    if o.enabled == Some(false) && cfg.enabled {
        cfg.enabled = false;
        report.set("enabled", from);
    }
    if let Some(paused) = o.paused {
        cfg.paused = paused;
        report.set("paused", from);
    }
    if o.harness.is_some_and(|k| k != AgentKind::Shell) {
        cfg.harness = o.harness;
        report.set("harness", from);
    }
    for (kind, key, model) in [
        (AgentKind::ClaudeCode, "claude-code", &o.claude_code),
        (AgentKind::Codex, "codex", &o.codex),
        (AgentKind::OpenCode, "opencode", &o.opencode),
    ] {
        if let Some(model) = model.clone().filter(|m| !m.model.trim().is_empty()) {
            cfg.set_model(kind, Some(model));
            report.set(key, from);
        }
    }
    add_shared(cfg, o, from, report);
}

/// Note a key a committed file asked for and was not allowed.
fn ignore_key(report: &mut OverlayReport, key: &str) {
    if !report.ignored.iter().any(|k| k == key) {
        report.ignored.push(key.to_string());
    }
}

/// A committed file is outside-written input: it may switch doppel off or
/// pause it, lower autonomy and caps, mute watches, add instructions, and
/// declare watches (which wait for the user's consent) and routines. It may
/// not raise anything, nor pick harnesses or models (those spend the user's
/// money). What it may not do is reported, not applied.
fn apply_repo_overlay(cfg: &mut DoppelConfig, o: &DoppelOverlay, report: &mut OverlayReport) {
    let from = SourceOrigin::Repo;
    let ignore = ignore_key;
    if o.enabled == Some(false) && cfg.enabled {
        cfg.enabled = false;
        report.set("enabled", from);
    }
    if o.paused == Some(true) && !cfg.paused {
        cfg.paused = true;
        report.set("paused", from);
    }
    // Only ever downwards: `Off < Ask < Auto`, `Off < Patch < Minor`, and
    // for the web `false < true` (it may switch the web off, never on).
    macro_rules! lower {
        ($($field:ident),*) => {$(
            if let Some(value) = o.$field {
                if value < cfg.$field {
                    cfg.$field = value;
                    report.set(stringify!($field), from);
                } else if value > cfg.$field {
                    ignore(report, stringify!($field));
                }
            }
        )*};
    }
    lower!(
        research,
        research_web,
        fix,
        observe,
        auto_merge_dependabot,
        max_open,
        daily_strong_cap
    );
    if let Some(stages) = &o.lifecycle {
        let mut levels = cfg.lifecycle.unwrap_or_else(|| Lifecycle::of_switches(cfg));
        let mut lowered = false;
        for stage in WorkStage::ALL {
            let Some(theirs) = stages.level(stage) else {
                continue;
            };
            if theirs < levels.level(stage) {
                levels.set(stage, theirs);
                lowered = true;
            } else if theirs > levels.level(stage) {
                ignore(report, "lifecycle");
            }
        }
        if lowered {
            cfg.lifecycle = Some(levels);
            report.set("lifecycle", from);
        }
    }
    // Waiting longer before a look is doing less.
    if let Some(secs) = o.quiet_secs {
        if secs > cfg.quiet_secs {
            cfg.quiet_secs = secs;
            report.set("quiet_secs", from);
        } else if secs < cfg.quiet_secs {
            ignore(report, "quiet_secs");
        }
    }
    // A longer interval is doing less; `0` (never) is the least of all.
    for (key, ours, theirs) in [
        (
            "heartbeat_minutes",
            &mut cfg.heartbeat_minutes,
            o.heartbeat_minutes,
        ),
        ("ideas_days", &mut cfg.ideas_days, o.ideas_days),
    ] {
        let Some(theirs) = theirs else { continue };
        let less = *ours != 0 && (theirs == 0 || theirs > *ours);
        if less {
            *ours = theirs;
            report.set(key, from);
        } else if theirs != *ours {
            ignore(report, key);
        }
    }
    if o.harness.is_some() {
        ignore(report, "harness");
    }
    for (key, model) in [
        ("claude-code", &o.claude_code),
        ("codex", &o.codex),
        ("opencode", &o.opencode),
    ] {
        if model.is_some() {
            ignore(report, key);
        }
    }
    if o.strong.is_some() {
        ignore(report, "strong");
    }
    // Whatever it says, what a committed watch prints is outside input.
    let mut sanitized = o.clone();
    for watch in &mut sanitized.watches {
        watch.outside_written = None;
    }
    add_shared(cfg, &sanitized, from, report);
}

/// What both overlays add rather than replace: instructions, mutes, and
/// the watches and routines they declare. An id that is already taken is
/// replaced by the user's own file and refused from a committed one.
fn add_shared(
    cfg: &mut DoppelConfig,
    o: &DoppelOverlay,
    from: SourceOrigin,
    report: &mut OverlayReport,
) {
    let mut added = 0;
    for text in &o.instructions {
        let text: String = crate::doppel::redact_text(text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(MAX_INSTRUCTION_CHARS)
            .collect();
        if text.is_empty()
            || added >= MAX_OVERLAY_INSTRUCTIONS
            || cfg
                .instructions
                .iter()
                .chain(&cfg.repo_instructions)
                .any(|i| i.eq_ignore_ascii_case(&text))
        {
            continue;
        }
        if from == SourceOrigin::Repo {
            cfg.repo_instructions.push(text);
        } else {
            cfg.instructions.push(text);
        }
        added += 1;
    }
    if added > 0 {
        report.set("instructions", from);
    }
    let before = cfg.muted.len();
    for watch in o.muted.iter().map(|w| w.trim()).filter(|w| !w.is_empty()) {
        if !cfg.is_muted(watch) {
            cfg.muted.push(watch.to_string());
        }
    }
    if cfg.muted.len() != before {
        report.set("muted", from);
    }
    let key = |name: &str| crate::doppel::sources::slug(name);
    for watch in &o.watches {
        let mut watch = watch.clone();
        watch.origin = from;
        let id = key(&watch.name);
        match cfg.watches.iter().position(|w| key(&w.name) == id) {
            Some(_) if from == SourceOrigin::Repo => ignore_key(report, &format!("watches.{id}")),
            Some(at) => cfg.watches[at] = watch,
            None if cfg.watches.len() < MAX_CUSTOM_WATCHES => cfg.watches.push(watch),
            None => ignore_key(report, &format!("watches.{id}")),
        }
    }
    for routine in &o.routines {
        let mut routine = routine.clone();
        routine.origin = from;
        let id = key(&routine.name);
        match cfg.routines.iter().position(|r| key(&r.name) == id) {
            Some(_) if from == SourceOrigin::Repo => ignore_key(report, &format!("routines.{id}")),
            Some(at) => cfg.routines[at] = routine,
            None if cfg.routines.len() < MAX_ROUTINES => cfg.routines.push(routine),
            None => ignore_key(report, &format!("routines.{id}")),
        }
    }
}

/// Set one `[doppel]` capability (`research`, `fix`, `observe`) in
/// the text of a `project.toml`, leaving every other key and comment as it
/// is. Refuses a file that does not parse rather than rewriting it.
pub fn set_overlay_autonomy(raw: &str, key: &str, to: Autonomy) -> Result<String, String> {
    if !matches!(key, "research" | "fix" | "observe") {
        return Err(format!("`{key}` is not something doppel asks about"));
    }
    let value = match to {
        Autonomy::Off => "off",
        Autonomy::Ask => "ask",
        Autonomy::Auto => "auto",
    };
    set_overlay_value(raw, key, toml_edit::value(value))
}

/// Set one stage of `[doppel.lifecycle]` in the text of a `project.toml`,
/// or with `None` drop it so the stage follows every project's again,
/// leaving every other key and comment as it is. Refuses a file that does
/// not parse rather than rewriting it.
pub fn set_overlay_lifecycle(
    raw: &str,
    stage: WorkStage,
    to: Option<Level>,
) -> Result<String, String> {
    let mut doc: toml_edit::DocumentMut = raw
        .parse()
        .map_err(|e| format!("project.toml does not parse, so it was left alone: {e}"))?;
    let doppel = doc
        .entry("doppel")
        .or_insert(toml_edit::table())
        .as_table_like_mut()
        .ok_or("`doppel` in project.toml is not a table")?;
    match to {
        Some(level) => {
            doppel
                .entry("lifecycle")
                .or_insert(toml_edit::table())
                .as_table_like_mut()
                .ok_or("`doppel.lifecycle` in project.toml is not a table")?
                .insert(stage.as_str(), toml_edit::value(level.as_str()));
        }
        None => {
            let emptied = doppel
                .get_mut("lifecycle")
                .and_then(toml_edit::Item::as_table_like_mut)
                .is_some_and(|t| {
                    t.remove(stage.as_str());
                    t.is_empty()
                });
            if emptied {
                doppel.remove("lifecycle");
            }
        }
    }
    Ok(doc.to_string())
}

/// Set `[doppel] research_web` in the text of a `project.toml`, leaving
/// every other key and comment as it is. Refuses a file that does not
/// parse rather than rewriting it.
pub fn set_overlay_research_web(raw: &str, on: bool) -> Result<String, String> {
    set_overlay_value(raw, "research_web", toml_edit::value(on))
}

fn set_overlay_value(raw: &str, key: &str, value: toml_edit::Item) -> Result<String, String> {
    let mut doc: toml_edit::DocumentMut = raw
        .parse()
        .map_err(|e| format!("project.toml does not parse, so it was left alone: {e}"))?;
    let doppel = doc
        .entry("doppel")
        .or_insert(toml_edit::table())
        .as_table_like_mut()
        .ok_or("`doppel` in project.toml is not a table")?;
    doppel.insert(key, value);
    Ok(doc.to_string())
}

/// Deserialize `T`, or `None` with a warning when the value does not fit.
/// A typo in a doppel overlay must not make its file unreadable: a broken
/// `.raum.toml` would drop its hydration settings too.
fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = Value::deserialize(deserializer)?;
    match value.clone().try_into::<T>() {
        Ok(parsed) => Ok(Some(parsed)),
        Err(e) => {
            tracing::warn!(error = %e, %value, "doppel: ignoring a setting it cannot read");
            Ok(None)
        }
    }
}

/// [`lenient`] for a list: entries that do not fit are dropped one by one.
fn lenient_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let Value::Array(items) = Value::deserialize(deserializer)? else {
        tracing::warn!("doppel: ignoring a setting that should be a list");
        return Ok(Vec::new());
    };
    Ok(items
        .into_iter()
        .filter_map(|item| match item.clone().try_into::<T>() {
            Ok(parsed) => Some(parsed),
            Err(e) => {
                tracing::warn!(error = %e, %item, "doppel: ignoring an entry it cannot read");
                None
            }
        })
        .collect())
}

/// The global `[doppel]` of `config.toml`, key by key: a key whose value does
/// not fit is dropped with a warning and keeps its default, every other key
/// is read. `[doppel]` is meant to be edited by hand, and a typo in it must
/// not make the whole file unreadable — that would quarantine `config.toml`
/// and reset every other setting with it.
fn lenient_doppel<'de, D>(deserializer: D) -> Result<DoppelConfig, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    if let Ok(cfg) = value.clone().try_into::<DoppelConfig>() {
        return Ok(cfg);
    }
    let Value::Table(table) = value else {
        tracing::warn!("doppel: ignoring a [doppel] that is not a table");
        return Ok(DoppelConfig::default());
    };
    let mut readable = toml::Table::new();
    for (key, value) in table {
        let mut one = toml::Table::new();
        one.insert(key.clone(), value.clone());
        match Value::Table(one).try_into::<DoppelConfig>() {
            Ok(_) => {
                readable.insert(key, value);
            }
            Err(e) => {
                tracing::warn!(%key, error = %e, "doppel: ignoring a setting it cannot read");
            }
        }
    }
    Value::Table(readable)
        .try_into()
        .map_err(serde::de::Error::custom)
}

/// Per-harness launch configuration (extra CLI flags appended at spawn time).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HarnessesConfig {
    #[serde(skip_serializing_if = "HarnessConfig::is_default")]
    pub shell: HarnessConfig,
    #[serde(
        rename = "claude-code",
        skip_serializing_if = "ClaudeCodeConfig::is_default"
    )]
    pub claude_code: ClaudeCodeConfig,
    #[serde(skip_serializing_if = "HarnessConfig::is_default")]
    pub codex: HarnessConfig,
    #[serde(skip_serializing_if = "HarnessConfig::is_default")]
    pub opencode: HarnessConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HarnessConfig {
    /// Extra CLI flags appended verbatim to the harness binary command.
    /// Example: `--verbose --model claude-opus-4-5`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_flags: Option<String>,
}

impl HarnessConfig {
    pub fn is_default(&self) -> bool {
        self.extra_flags.is_none()
    }
}

/// Claude Code-specific config. Extends [`HarnessConfig`] with a knob for
/// fullscreen (alt-screen) rendering: Claude Code 2.1.89+ honours
/// `CLAUDE_CODE_NO_FLICKER=1` to switch from inline to alt-screen, which
/// sidesteps Ink's hard-wrap-into-scrollback corruption on resize/reattach.
/// When fullscreen is on, raum also injects `CLAUDE_CODE_ALT_SCREEN_FULL_REPAINT=1`
/// so every frame repaints all cells — otherwise Claude's incremental alt-screen
/// updates drift and corrupt heavy TUIs like agent-teams / FleetView (Claude only
/// auto-enables full repaint on Windows). raum defaults to fullscreen and exposes
/// the inline path as an opt-out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClaudeCodeConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_flags: Option<String>,
    /// `true` (default) → inject `CLAUDE_CODE_NO_FLICKER=1` so Claude paints
    /// the alt-screen and never emits hard-wrapped bytes into scrollback.
    /// `false` → legacy inline mode; resize/restart will need snapshot replay
    /// and will exhibit residual Ink hard-wrap artifacts.
    #[serde(rename = "fullscreen")]
    pub fullscreen: bool,
}

impl Default for ClaudeCodeConfig {
    fn default() -> Self {
        Self {
            extra_flags: None,
            fullscreen: true,
        }
    }
}

impl ClaudeCodeConfig {
    pub fn is_default(&self) -> bool {
        self.extra_flags.is_none() && self.fullscreen
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorktreeConfig {
    /// High-level path preset. `Custom` means `path_pattern` is the source of
    /// truth; `SiblingGroup`/`Nested` map to fixed pattern constants and the
    /// pattern is normalized server-side on write.
    #[serde(rename = "pathStrategy", default = "PathStrategy::default_for_serde")]
    pub path_strategy: PathStrategy,
    #[serde(rename = "pathPattern")]
    pub path_pattern: String,
    #[serde(rename = "branchPrefixMode")]
    pub branch_prefix_mode: BranchPrefixMode,
    #[serde(rename = "branchPrefixCustom", skip_serializing_if = "Option::is_none")]
    pub branch_prefix_custom: Option<String>,
    /// Optional executable scripts that run before / after worktree creation.
    /// Defaults omit the entire table from serialized TOML.
    #[serde(default, skip_serializing_if = "WorktreeHooks::is_default")]
    pub hooks: WorktreeHooks,
}

impl Default for WorktreeConfig {
    fn default() -> Self {
        Self {
            path_strategy: PathStrategy::default(),
            path_pattern: NESTED_PATH_PATTERN.to_string(),
            branch_prefix_mode: BranchPrefixMode::None,
            branch_prefix_custom: None,
            hooks: WorktreeHooks::default(),
        }
    }
}

/// User-defined executable scripts run around worktree creation.
///
/// * `pre_create` runs before `git worktree add` (cwd = project root); failure aborts creation.
/// * `post_create` runs after hydration completes (cwd = new worktree); failure leaves the
///   worktree in place so the user can inspect partial state.
///
/// Hook paths may be absolute or relative; relative paths resolve against the project root.
/// Scripts receive context via env vars: `RAUM_PHASE`, `RAUM_PROJECT_SLUG`, `RAUM_PROJECT_ROOT`,
/// `RAUM_WORKTREE_PATH`, `RAUM_BRANCH`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorktreeHooks {
    #[serde(rename = "preCreate", skip_serializing_if = "Option::is_none")]
    pub pre_create: Option<String>,
    #[serde(rename = "postCreate", skip_serializing_if = "Option::is_none")]
    pub post_create: Option<String>,
    /// Per-hook timeout in seconds. `0` disables the timeout.
    #[serde(rename = "timeoutSecs", default = "default_hook_timeout_secs")]
    pub timeout_secs: u32,
}

pub const DEFAULT_HOOK_TIMEOUT_SECS: u32 = 300;

fn default_hook_timeout_secs() -> u32 {
    DEFAULT_HOOK_TIMEOUT_SECS
}

impl Default for WorktreeHooks {
    fn default() -> Self {
        Self {
            pre_create: None,
            post_create: None,
            timeout_secs: DEFAULT_HOOK_TIMEOUT_SECS,
        }
    }
}

impl WorktreeHooks {
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.pre_create.is_none()
            && self.post_create.is_none()
            && self.timeout_secs == DEFAULT_HOOK_TIMEOUT_SECS
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BranchPrefixMode {
    #[default]
    None,
    Username,
    Custom,
}

/// Worktree path preset. `Custom` keeps `path_pattern` as the source of truth.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PathStrategy {
    /// Group all worktrees in a sibling folder next to the project root.
    SiblingGroup,
    /// Nest worktrees inside the project at `<root>/.raum/<branch>`. raum's
    /// default — keeps every worktree under the project's own `.raum/` dir.
    #[default]
    Nested,
    /// Freeform — `path_pattern` controls the layout.
    Custom,
}

impl PathStrategy {
    /// Pattern constant for non-custom presets. `None` for `Custom`.
    #[must_use]
    pub fn preset_pattern(self) -> Option<&'static str> {
        match self {
            Self::SiblingGroup => Some(SIBLING_GROUP_PATH_PATTERN),
            Self::Nested => Some(NESTED_PATH_PATTERN),
            Self::Custom => None,
        }
    }

    /// Reverse map: classify a pattern string back into its preset, or
    /// `Custom` when it doesn't match a known one. Used to derive the
    /// strategy for legacy configs that predate the field.
    ///
    /// Legacy alias tokens are canonicalized first (`{repo-name}` →
    /// `{base-folder}`, `{worktree-slug}` → `{branch-slug}`) so a pattern saved
    /// by an older raum (the settings UI used to persist the alias forms) still
    /// classifies into its preset. This mirrors `canonicalizePattern` in
    /// `frontend/src/components/settings-modal/utils.ts`, keeping the Settings
    /// modal, the create-worktree modal, and Project Settings in agreement.
    #[must_use]
    pub fn infer_from_pattern(pattern: &str) -> Self {
        let canon = pattern
            .replace("{repo-name}", "{base-folder}")
            .replace("{worktree-slug}", "{branch-slug}");
        match canon.as_str() {
            SIBLING_GROUP_PATH_PATTERN => Self::SiblingGroup,
            NESTED_PATH_PATTERN => Self::Nested,
            _ => Self::Custom,
        }
    }

    /// Serde default: when the field is absent in legacy TOML the inference
    /// happens in `WorktreeConfig` after deserialization (see
    /// `WorktreeConfig::normalize`). At serde-default time we don't yet have
    /// the pattern in scope, so fall back to the type default.
    fn default_for_serde() -> Self {
        Self::default()
    }
}

impl WorktreeConfig {
    /// Reconcile `path_strategy` and `path_pattern`:
    ///
    /// * Non-`Custom` strategy → force `path_pattern` to the preset constant
    ///   so the two never drift out of sync after a write.
    /// * Legacy configs (where `path_strategy` defaulted to `SiblingGroup`
    ///   but the pattern is something else) → flip strategy to whatever the
    ///   pattern infers to. This keeps the UI honest for users who never
    ///   touched the new field.
    pub fn normalize(&mut self) {
        match self.path_strategy {
            PathStrategy::Custom => { /* freeform — leave pattern as-is. */ }
            preset => {
                let expected = preset.preset_pattern().expect("non-custom has pattern");
                if self.path_pattern != expected {
                    // If the user-typed pattern doesn't match the chosen
                    // preset, the pattern wins and we re-classify.
                    let inferred = PathStrategy::infer_from_pattern(&self.path_pattern);
                    if inferred == preset {
                        // Strategy is consistent; just snap pattern to the
                        // canonical constant (no-op for already-equal).
                        self.path_pattern = expected.to_string();
                    } else {
                        self.path_strategy = inferred;
                    }
                }
            }
        }
    }

    /// Overlay the globally-configured worktree path (Settings → Worktrees) onto
    /// this config.
    ///
    /// The worktree *path* is a single global setting shared by every project —
    /// `project.toml` / `.raum.toml` no longer carry per-project path overrides —
    /// so this replaces `path_pattern` / `path_strategy` while leaving
    /// branch-prefix and hooks untouched. An empty global pattern falls back to
    /// the built-in default.
    pub fn apply_global_path(&mut self, global: &WorktreeConfig) {
        let p = global.path_pattern.trim();
        self.path_pattern = if p.is_empty() {
            NESTED_PATH_PATTERN.to_string()
        } else {
            p.to_string()
        };
        self.path_strategy = PathStrategy::infer_from_pattern(&self.path_pattern);
    }
}

/// Cosmetic / chrome-only preferences: purely visual knobs that don't affect
/// terminal rendering correctness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    /// Curated VSCode theme id (e.g. "dracula", "tokyo-night"). The runtime
    /// catalog lives in `frontend/src/themes/catalog/`. Defaults to
    /// `raum-default-dark` so a fresh install matches today's look.
    #[serde(default = "default_theme_id")]
    pub theme_id: String,
    /// Path to a user-supplied VSCode theme JSON. When `Some`, takes
    /// precedence over `theme_id` so a BYO theme survives across launches
    /// without hijacking the curated picker selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_theme_path: Option<PathBuf>,
}
pub const DEFAULT_THEME_ID: &str = "raum-default-dark";

fn default_theme_id() -> String {
    DEFAULT_THEME_ID.to_string()
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            theme_id: DEFAULT_THEME_ID.to_string(),
            custom_theme_path: None,
        }
    }
}

/// Top-bar project-tab behaviour. Session-less projects already auto-suspend
/// (derived in the frontend); this adds an OPTIONAL time-based hide: collapse a
/// project's tab when none of its harnesses have been *used* (a prompt typed +
/// sent) within `auto_hide_inactive_days`. The active project, and any project
/// with a harness needing attention, are never hidden. Disabled by default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectsConfig {
    /// Hide project tabs with no harness-prompt activity in the threshold window.
    pub auto_hide_inactive: bool,
    /// Days of inactivity before a project's tab is hidden (min 1).
    #[serde(default = "default_auto_hide_inactive_days")]
    pub auto_hide_inactive_days: u32,
}

fn default_auto_hide_inactive_days() -> u32 {
    14
}

impl Default for ProjectsConfig {
    fn default() -> Self {
        Self {
            auto_hide_inactive: false,
            auto_hide_inactive_days: default_auto_hide_inactive_days(),
        }
    }
}

/// Terminal/harness lifecycle behaviour. `auto_dock_inactive` moves a harness or
/// terminal that hasn't been used (a prompt sent, the pane focused, or just
/// created) within `auto_dock_inactive_days` into the dock — per individual tab,
/// so an idle tab is pulled out even when a sibling tab is still active. The
/// staleness check is derived in the frontend (it holds the per-session activity
/// timestamps); this only stores the preference. Disabled by default; a
/// working/waiting harness is never auto-docked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalsConfig {
    /// Dock terminals/harnesses with no activity in the threshold window.
    pub auto_dock_inactive: bool,
    /// Days of inactivity before a terminal/harness is docked (min 1).
    #[serde(default = "default_auto_dock_inactive_days")]
    pub auto_dock_inactive_days: u32,
    /// macOS only — birth the `-L raum` tmux server with its TCC "responsible
    /// process" disclaimed. Off by default.
    ///
    /// Sequoia's App Data protection charges a foreign-container read to the
    /// *responsible process* of whoever performed it. Every shell in a pane —
    /// and every tool it runs (`docker`, `pulumi`, …) — is a descendant of the
    /// tmux server, so that's the process the prompt names.
    ///
    /// `false` (default): responsibility stays with raum.app. Its Developer-ID
    /// signature gives TCC a stable identity to pin the decision to, so one
    /// "Allow" sticks — and ticking raum.app in System Settings ▸ Privacy &
    /// Security ▸ Full Disk Access silences the whole class permanently.
    ///
    /// `true`: the server disclaims and becomes its own responsible process
    /// (what iTerm2 / WezTerm / Ghostty do), keeping shell-earned grants off
    /// raum.app's identity. The cost is that grants then hang off the `tmux`
    /// binary, which Homebrew ships ad-hoc signed (`TeamIdentifier=not set`) —
    /// TCC has nothing durable to pin them to and re-prompts, and any
    /// Full Disk Access entry is bound to a Cellar path a `brew upgrade`
    /// invalidates.
    ///
    /// Opting in also sets `exit-empty off` on the raum socket — without it the
    /// freshly disclaimed server reaps itself before the first session can
    /// reach it — so the server outlives its last session instead of exiting.
    ///
    /// Snapshotted at app launch and applied when the server is *born*, so a
    /// change needs both: raum relaunched (to re-read it) and a cold socket
    /// (`tmux -L raum kill-server`, which ends every live session — do it
    /// deliberately). Editing the file alone changes nothing.
    #[serde(default)]
    pub disclaim_tcc_responsibility: bool,
    /// Set when the user accepts the one-time "restart the terminal server"
    /// prompt; consumed and cleared on the next launch, before rehydrate.
    ///
    /// The restart cannot happen in place: killing the server ends every live
    /// session, and doing it while raum is running would tear panes down under
    /// their attached control-mode clients. Deferring it to the next boot puts
    /// it at the one quiet point where raum already knows how to rebuild
    /// everything — the cold-server path a reboot takes, which reclassifies
    /// tracked harness rows as recoverable and resumes them.
    #[serde(default)]
    pub restart_server_on_next_launch: bool,
    /// Set when the user dismisses that prompt for good.
    ///
    /// Only needed for someone who declines: accepting is self-clearing,
    /// because the restart replaces the legacy server and the detector stops
    /// matching. A fresh install never sets either flag.
    #[serde(default)]
    pub server_restart_hint_dismissed: bool,
    /// The tmux server version whose "known display bug — restart/upgrade"
    /// notice the user dismissed. Keyed by version, not a bool, so a later
    /// server that is *differently* buggy re-notifies while the dismissed one
    /// stays quiet. Cleared implicitly by upgrading: a fixed version never
    /// matches the buggy-range check, so the stale value is inert.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmux_version_hint_dismissed_for: Option<String>,
}

fn default_auto_dock_inactive_days() -> u32 {
    1
}

impl Default for TerminalsConfig {
    fn default() -> Self {
        Self {
            auto_dock_inactive: false,
            auto_dock_inactive_days: default_auto_dock_inactive_days(),
            disclaim_tcc_responsibility: false,
            restart_server_on_next_launch: false,
            server_restart_hint_dismissed: false,
            tmux_version_hint_dismissed_for: None,
        }
    }
}

/// Dock / taskbar badge verbosity. Independent of the OS-notification
/// toggles — a user can silence notifications but still want the glance
/// value of a badge, or vice versa.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BadgeMode {
    /// Never set a badge count. The app clears the badge on every update.
    Off,
    /// Count only open permission requests (the subset of `waiting` that
    /// blocks on user approval).
    Critical,
    /// Count every agent currently in `waiting`, `completed`, or `errored`.
    /// Default — strict superset of the pre-verbosity behavior.
    #[default]
    AllUnread,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationsConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sound: Option<String>,
    /// §11.4 — set to `true` after the one-time "notifications denied" hint
    /// banner has been shown. Prevents the in-app banner from reappearing on
    /// every launch when the user has declined OS notification permission.
    #[serde(default)]
    pub notifications_hint_shown: bool,
    /// §11 — fire an OS notification when an agent transitions to `waiting`
    /// (needs user input). Defaults to `true`.
    #[serde(default = "default_true")]
    pub notify_on_waiting: bool,
    /// §11 — fire an OS notification when an agent transitions to `completed`
    /// or `errored` (agent is done). Defaults to `true`.
    #[serde(default = "default_true")]
    pub notify_on_done: bool,
    /// §11 — master switch for OS notification banners. When `false`, the
    /// frontend skips `sendNotification` (and the toast fallback) for every
    /// event regardless of `notify_on_waiting` / `notify_on_done`. The dock
    /// badge keeps updating because `badge_mode` is an independent channel.
    /// Defaults to `true`.
    #[serde(default = "default_true")]
    pub notify_banner_enabled: bool,
    /// §11.3 — dock/taskbar badge verbosity. Defaults to [`BadgeMode::AllUnread`].
    #[serde(default)]
    pub badge_mode: BadgeMode,
}

fn default_true() -> bool {
    true
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            sound: None,
            notifications_hint_shown: false,
            notify_on_waiting: true,
            notify_on_done: true,
            notify_banner_enabled: true,
            badge_mode: BadgeMode::default(),
        }
    }
}

/// Auto-updater preferences. The signing key + endpoint live in
/// `tauri.conf.json`; this struct only captures per-user toggles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdaterConfig {
    /// Run a background `check()` a few seconds after launch and surface a
    /// non-blocking toast if a newer release is available. On by default;
    /// the frontend still skips the check in dev builds.
    #[serde(default = "default_true")]
    pub check_on_launch: bool,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            check_on_launch: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SidebarConfig {
    pub width_px: u32,
    pub collapsed: bool,
}

impl Default for SidebarConfig {
    fn default() -> Self {
        Self {
            width_px: 280,
            collapsed: false,
        }
    }
}

/// User `keybindings.toml` — action-name → accelerator string overrides.
/// Invalid / unknown accelerators are tolerated at load time; they are logged
/// and dropped when the keymap is assembled (§12.2 / §12.5).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Keybindings {
    pub overrides: BTreeMap<String, String>,
}

/// Per-project `project.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectConfig {
    // Primitives first for TOML ordering.
    pub slug: String,
    pub name: String,
    pub root_path: PathBuf,
    pub color: String,
    /// Optional override for the project's sigil glyph. When `None`, the UI
    /// derives one from `slug` via `crate::sigil::derive_sigil`. Persisted to
    /// `project.toml` only when the user explicitly picks a value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sigil: Option<String>,
    /// Whether hydration/worktree edits should be written to `.raum.toml`
    /// (when a committed one is present) instead of this file.
    pub in_repo_settings: bool,
    /// Manually shelved from the top-bar tab list (non-destructive). Auto-suspend
    /// of session-less projects is derived in the frontend and never written
    /// here. Persisted only when `true` so existing files round-trip unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    // Nested tables follow.
    pub hydration: HydrationManifest,
    pub worktree: WorktreeConfig,
    pub agent_defaults: AgentDefaults,
    /// This project's own doppel settings (see [`DoppelOverlay`]).
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub doppel: Option<DoppelOverlay>,
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    pub unknown: BTreeMap<String, Value>,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            slug: String::new(),
            name: String::new(),
            root_path: PathBuf::new(),
            color: "#7dd3fc".into(),
            sigil: None,
            in_repo_settings: false,
            hidden: false,
            hydration: HydrationManifest::default(),
            worktree: WorktreeConfig::default(),
            agent_defaults: AgentDefaults::default(),
            doppel: None,
            unknown: BTreeMap::new(),
        }
    }
}

/// How a new worktree gets the files git does not check out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HydrationMode {
    /// raum carries every gitignored path of the project root over, as a
    /// copy-on-write clone. `copy`, `symlink` and `exclude` adjust single paths.
    #[default]
    Auto,
    /// Only the paths listed in `copy` and `symlink` are carried over.
    Manual,
}

impl HydrationMode {
    #[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if passes a reference
    fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HydrationManifest {
    /// Persisted only when `manual`, so files written before the mode existed
    /// round-trip unchanged.
    #[serde(skip_serializing_if = "HydrationMode::is_auto")]
    pub mode: HydrationMode,
    /// Copied into the worktree. In `auto` mode: copied even when a built-in
    /// rule would leave the path out.
    pub copy: Vec<String>,
    /// Symlinked back to the project root (wins over `copy`).
    pub symlink: Vec<String>,
    /// `auto` mode only: gitignored paths to leave out.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentDefaults {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<AgentKind>,
    /// Per-harness silence-heuristic threshold overrides (milliseconds).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub silence_threshold_ms: BTreeMap<String, u64>,
}

/// `.raum.toml` schema — repo-level overrides for hydration + worktree + agent_defaults.
/// Unknown top-level keys are tolerated and surfaced via `unknown` so the loader
/// can log them at INFO (§2.6).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RaumToml {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hydration: Option<HydrationManifest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_defaults: Option<AgentDefaults>,
    /// doppel settings committed with the code. Outside-written: they may
    /// only make doppel do less (see [`resolve_doppel_config`]).
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub doppel: Option<DoppelOverlay>,
    #[serde(flatten, skip_serializing_if = "BTreeMap::is_empty")]
    pub unknown: BTreeMap<String, Value>,
}

/// Merged result of `ProjectConfig` + optional `.raum.toml`.
/// Consumers call `ConfigStore::effective_project` (§2.6) to build this.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EffectiveProjectConfig {
    pub slug: String,
    pub name: String,
    pub root_path: PathBuf,
    pub color: String,
    /// Resolved sigil — always concrete (derived from slug when no explicit
    /// override is set on the project).
    pub sigil: String,
    pub hydration: HydrationManifest,
    pub worktree: WorktreeConfig,
    pub agent_defaults: AgentDefaults,
    pub in_repo_settings: bool,
    /// True if this came from a merge with a committed `.raum.toml`.
    pub has_raum_toml: bool,
}

/// `state/sessions.toml` — transient cross-project session index.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionState {
    #[serde(rename = "session", default)]
    pub sessions: Vec<TrackedSession>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackedSession {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opencode_port: Option<u16>,
    pub kind: AgentKind,
    pub created_at_unix_ms: u64,
    /// Last harness state observed for this session. Written by the agent
    /// event bridge on every transition; read on reattach to seed the fresh
    /// `AgentStateMachine` so reloaded panes retain their waiting/working
    /// indicators instead of resetting to `Idle`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_state: Option<AgentState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_state_at_unix_ms: Option<u64>,
    /// Whether the user has already *seen* this session's `last_state` — the
    /// completion was surfaced (and dismissed) in the attention rail before
    /// the last webview reload / app restart. Persisted so recovery restores
    /// the pre-reload rail exactly: an acked completion stays quiet instead
    /// of re-flooding "done" as if it just happened, while a completion that
    /// fired *while* the app was gone (unacked) still surfaces once. Reset to
    /// `false` by `update_session_last_state` on every fresh transition (a new
    /// state is unread again). Skipped from the serialized TOML when `false`
    /// so existing rows never gain a churn-only line on upgrade.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last_state_acked: bool,
    /// Most recent user-submitted prompt for this session. Persisted so a
    /// freshly relaunched raum can repopulate the tab subtitle without
    /// waiting for the user to submit again. Truncated upstream by
    /// `truncate_prompt` to keep the file small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt_at_unix_ms: Option<u64>,
    /// Who wrote that prompt (`crate::provenance`). Missing on rows
    /// written before authors were recorded, which reads as unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt_author: Option<PromptAuthor>,
    /// The harness's *own* session id (Claude Code / Codex UUID),
    /// captured from the hook payload on the first `UserPromptSubmit`
    /// event. Persisted so post-restart pane overlays can disambiguate
    /// between multiple sessions sharing one worktree directory:
    /// without it, the on-disk transcript heuristic ("newest jsonl in
    /// the worktree") returns the same file for every pane in the
    /// project. Optional because shell sessions and harnesses with no
    /// hook flow never set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_session_id: Option<String>,
}

/// `state/active-layout.toml` — snapshot of the runtime grid including live
/// session bindings. Written on every debounced change by the frontend; read
/// at startup to rehydrate the grid without user action.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActiveLayoutState {
    /// Unix seconds when this snapshot was last written.
    pub saved_at: u64,
    /// Project / worktree context at the time of save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    /// Per-project sidebar scope at the time of save: `slug → worktree path`.
    /// Missing slugs default to the cross-worktree "all" view on rehydrate.
    /// Persisted so switching projects after a restart restores whichever
    /// worktree row was active before the app was last closed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub worktree_scopes: BTreeMap<String, String>,
    /// Cell id of the pane that held keyboard focus at save time. Restored on
    /// launch so the first keystroke lands without a click, and used by the
    /// boot rehydrate to register that pane's session first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_pane_id: Option<String>,
    #[serde(default, alias = "cell")]
    pub cells: Vec<ActiveLayoutCell>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveLayoutCell {
    pub id: String,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub kind: AgentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    pub active_tab_id: String,
    #[serde(default, alias = "tab")]
    pub tabs: Vec<ActiveLayoutTab>,
    /// Off-tree state: pane is registered but not in the BSP layout. Lives
    /// in the dock; restored to the grid via `splitFocusedOrRoot` on click.
    /// When true, `x/y/w/h` are not used at load time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub minimized: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveLayoutTab {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// User-chosen display label shown in the pane's tab strip. When unset,
    /// the UI falls back to the harness icon + state indicator only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Per-tab project binding, captured at tab-spawn time. Lets a tab stay
    /// pointed at the worktree it was created under even if the pane's
    /// pane-level `project_slug` later moves or the sidebar scope changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_slug: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    /// An agent tab: where a press on a suggested command's run button runs
    /// it, once the user chose (`agent` or `terminal`). Read by the frontend
    /// only, which ignores any other value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_route: Option<String>,
    /// A shell tab opened to run an agent's suggested commands: the agent's
    /// tab id. Its next command in a terminal is typed here too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs_for: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip<T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug>(value: T) {
        let raw = toml::to_string_pretty(&value).expect("serialize");
        let back: T = toml::from_str(&raw).expect("deserialize");
        assert_eq!(value, back, "round-trip mismatch. raw was:\n{raw}");
    }

    #[test]
    fn config_roundtrip_defaults() {
        roundtrip(Config::default());
    }

    /// The macOS TCC disclaim is opt-in and must stay that way: with it off,
    /// App Data prompts are charged to raum.app, whose Developer-ID signature
    /// lets TCC pin one "Allow" permanently (and lets Full Disk Access silence
    /// the class). Flipping the default would hand responsibility to an
    /// ad-hoc-signed Homebrew `tmux` that TCC re-prompts for indefinitely.
    #[test]
    fn tcc_disclaim_defaults_off_and_survives_a_missing_key() {
        assert!(!TerminalsConfig::default().disclaim_tcc_responsibility);

        // Pre-existing configs written before the key existed.
        let legacy: Config = toml::from_str("[terminals]\nauto_dock_inactive = true\n")
            .expect("legacy config parses");
        assert!(!legacy.terminals.disclaim_tcc_responsibility);

        let opted_in: Config = toml::from_str("[terminals]\ndisclaim_tcc_responsibility = true\n")
            .expect("opt-in config parses");
        assert!(opted_in.terminals.disclaim_tcc_responsibility);
    }

    #[test]
    fn config_roundtrip_custom() {
        let mut overrides = BTreeMap::new();
        overrides.insert("global-search".into(), "CmdOrCtrl+Shift+F".into());
        let cfg = Config {
            onboarded: true,
            notifications: NotificationsConfig {
                sound: Some("glass".into()),
                notifications_hint_shown: true,
                notify_on_waiting: true,
                notify_on_done: false,
                notify_banner_enabled: false,
                badge_mode: BadgeMode::Critical,
            },
            keybindings: Keybindings { overrides },
            sidebar: SidebarConfig {
                width_px: 320,
                collapsed: false,
            },
            worktree_config: WorktreeConfig {
                path_pattern: DEFAULT_PATH_PATTERN.into(),
                branch_prefix_mode: BranchPrefixMode::Custom,
                branch_prefix_custom: Some("feature/".into()),
                ..WorktreeConfig::default()
            },
            commit: CommitConfig {
                harness: Some(AgentKind::Codex),
                codex: Some(ModelOverride {
                    model: "gpt-5.5".into(),
                    effort: Some("medium".into()),
                }),
                ..CommitConfig::default()
            },
            ..Config::default()
        };
        roundtrip(cfg);
    }

    #[test]
    fn notifications_badge_mode_default_is_all_unread() {
        let cfg = NotificationsConfig::default();
        assert_eq!(cfg.badge_mode, BadgeMode::AllUnread);
    }

    #[test]
    fn notifications_badge_mode_serializes_snake_case() {
        let cfg = NotificationsConfig {
            badge_mode: BadgeMode::AllUnread,
            ..NotificationsConfig::default()
        };
        let raw = toml::to_string(&cfg).expect("serialize");
        assert!(
            raw.contains("badge_mode = \"all_unread\""),
            "expected snake_case badge_mode, got:\n{raw}"
        );
    }

    #[test]
    fn notifications_missing_badge_mode_defaults() {
        let raw = r"
            notify_on_waiting = true
            notify_on_done = true
        ";
        let cfg: NotificationsConfig = toml::from_str(raw).expect("deserialize");
        assert_eq!(cfg.badge_mode, BadgeMode::AllUnread);
    }

    #[test]
    fn notifications_notify_banner_enabled_defaults_true() {
        // Both a blank TOML block and a pre-banner-field config (missing
        // `notify_banner_enabled`) should deserialize to the on-by-default
        // banner state so existing user configs keep receiving banners
        // after upgrade.
        let cfg = NotificationsConfig::default();
        assert!(cfg.notify_banner_enabled);

        let raw = r"
            notify_on_waiting = true
            notify_on_done = true
        ";
        let cfg: NotificationsConfig = toml::from_str(raw).expect("deserialize");
        assert!(cfg.notify_banner_enabled);
    }

    #[test]
    fn project_config_roundtrip() {
        let mut silence_threshold_ms = BTreeMap::new();
        silence_threshold_ms.insert("codex".into(), 1500u64);
        let p = ProjectConfig {
            slug: "acme".into(),
            name: "Acme".into(),
            root_path: PathBuf::from("/tmp/acme"),
            hydration: HydrationManifest {
                copy: vec![".env".into()],
                symlink: vec!["node_modules".into()],
                ..HydrationManifest::default()
            },
            agent_defaults: AgentDefaults {
                default: Some(AgentKind::Codex),
                silence_threshold_ms,
            },
            ..ProjectConfig::default()
        };
        roundtrip(p);
    }

    #[test]
    fn project_config_hidden_roundtrips_and_skips_when_false() {
        // A visible project never gains a `hidden` line (no diff churn for
        // existing users); a shelved one persists and round-trips.
        let visible = ProjectConfig {
            slug: "acme".into(),
            name: "Acme".into(),
            root_path: PathBuf::from("/tmp/acme"),
            ..ProjectConfig::default()
        };
        let raw = toml::to_string_pretty(&visible).expect("serialize");
        assert!(
            !raw.contains("hidden"),
            "default project should not serialize `hidden`, got:\n{raw}"
        );

        let shelved = ProjectConfig {
            hidden: true,
            ..visible
        };
        let raw = toml::to_string_pretty(&shelved).expect("serialize");
        assert!(
            raw.contains("hidden = true"),
            "shelved project should serialize `hidden = true`, got:\n{raw}"
        );
        roundtrip(shelved);
    }

    #[test]
    fn raum_toml_roundtrip_partial() {
        let rt = RaumToml {
            hydration: Some(HydrationManifest {
                copy: vec![".env".into()],
                symlink: vec!["node_modules".into()],
                ..HydrationManifest::default()
            }),
            worktree: Some(WorktreeConfig {
                path_pattern: "{parent-dir}/wt/{branch-slug}".into(),
                branch_prefix_mode: BranchPrefixMode::Username,
                branch_prefix_custom: None,
                ..WorktreeConfig::default()
            }),
            agent_defaults: None,
            doppel: None,
            unknown: BTreeMap::new(),
        };
        roundtrip(rt);
    }

    #[test]
    fn appearance_config_roundtrip_default() {
        // Default → TOML → struct should preserve theme_id and leave
        // custom_theme_path as None (skip_serializing_if guarantees the
        // field doesn't even appear in the serialized form).
        let cfg = AppearanceConfig::default();
        let raw = toml::to_string_pretty(&cfg).expect("serialize");
        assert!(
            raw.contains(DEFAULT_THEME_ID),
            "raw missing default theme_id: {raw}"
        );
        assert!(
            !raw.contains("custom_theme_path"),
            "default should omit custom_theme_path: {raw}"
        );
        let back: AppearanceConfig = toml::from_str(&raw).expect("deserialize");
        assert_eq!(cfg, back);
    }

    #[test]
    fn appearance_config_roundtrip_custom() {
        let cfg = AppearanceConfig {
            theme_id: "dracula".into(),
            custom_theme_path: Some(PathBuf::from("/tmp/custom-theme.json")),
        };
        roundtrip(cfg);
    }

    #[test]
    fn appearance_config_back_compat_missing_fields() {
        // Older configs may still carry removed appearance keys. Make sure
        // deserialization ignores them cleanly and keeps the current defaults.
        let raw = "glass_intensity = 50";
        let parsed: AppearanceConfig = toml::from_str(raw).expect("parse");
        assert_eq!(parsed.theme_id, DEFAULT_THEME_ID);
        assert!(parsed.custom_theme_path.is_none());
    }

    #[test]
    fn raum_toml_unknown_keys_survive() {
        let raw = r#"
            [hydration]
            copy = [".env"]
            symlink = []

            [unknown_future_key]
            foo = "bar"
        "#;
        let parsed: RaumToml = toml::from_str(raw).expect("parse");
        assert!(parsed.unknown.contains_key("unknown_future_key"));
    }

    fn overlay(raw: &str) -> DoppelOverlay {
        toml::from_str::<RaumToml>(raw)
            .expect("parse")
            .doppel
            .expect("a [doppel] table")
    }

    #[test]
    fn a_project_overlay_overrides_only_what_it_sets() {
        let global = DoppelConfig {
            research: Autonomy::Ask,
            instructions: vec!["Answer in German".into()],
            muted: vec!["issues".into()],
            ..DoppelConfig::default()
        };
        let local = overlay(
            r#"
            [doppel]
            research = "auto"
            max_open = 3
            paused = true
            harness = "codex"
            instructions = ["Migrations need a rollback"]
            muted = ["ideas"]
            [doppel.codex]
            model = "gpt-6-luna"
            [[doppel.watches]]
            name = "Staging health"
            command = "curl -fsS -m 5 https://staging.example/healthz"
            every_minutes = 15
            "#,
        );
        let (cfg, report) = resolve_doppel_config(&global, Some(&local), None);
        assert_eq!(cfg.research, Autonomy::Auto);
        assert_eq!(cfg.fix, Autonomy::Ask, "unset keys inherit");
        assert_eq!(cfg.max_open, 3);
        assert!(cfg.paused);
        assert_eq!(cfg.harness, Some(AgentKind::Codex));
        assert_eq!(cfg.codex.as_ref().unwrap().model, "gpt-6-luna");
        assert_eq!(
            cfg.instructions,
            vec!["Answer in German", "Migrations need a rollback"]
        );
        assert!(cfg.is_muted("issues") && cfg.is_muted("ideas"));
        assert_eq!(cfg.watches.len(), 1);
        assert_eq!(cfg.watches[0].origin, SourceOrigin::Project);
        assert_eq!(cfg.watches[0].every_minutes, 15);
        assert!(report.local && !report.repo);
        assert!(
            report
                .overridden
                .iter()
                .any(|k| k.key == "research" && k.from == SourceOrigin::Project)
        );
        // Not set anywhere: exactly the global settings.
        let (same, report) = resolve_doppel_config(&global, None, None);
        assert_eq!(same, global);
        assert!(report.overridden.is_empty());
    }

    #[test]
    fn a_project_overlay_cannot_switch_on_what_is_off_everywhere() {
        let off = DoppelConfig {
            enabled: false,
            ..DoppelConfig::default()
        };
        let on = overlay("[doppel]\nenabled = true\n");
        assert!(!effective_doppel_config(&off, Some(&on), None).enabled);
        let project_off = overlay("[doppel]\nenabled = false\n");
        assert!(
            !effective_doppel_config(&DoppelConfig::default(), Some(&project_off), None).enabled
        );
    }

    #[test]
    fn a_committed_overlay_can_only_make_doppel_do_less() {
        let global = DoppelConfig {
            research: Autonomy::Ask,
            fix: Autonomy::Auto,
            observe: Autonomy::Ask,
            auto_merge_dependabot: DependabotMerge::Patch,
            max_open: 5,
            daily_strong_cap: 6,
            heartbeat_minutes: 30,
            ..DoppelConfig::default()
        };
        let repo = overlay(
            r#"
            [doppel]
            research = "auto"          # raise: refused
            fix = "ask"                # lower: applied
            observe = "off"            # lower: applied
            auto_merge_dependabot = "minor"  # raise: refused
            max_open = 50              # raise: refused
            daily_strong_cap = 2       # lower: applied
            heartbeat_minutes = 5      # more often: refused
            quiet_secs = 10            # sooner: refused
            harness = "claude-code"    # spends money: refused
            enabled = true
            instructions = ["Never suggest frontend refactors"]
            muted = ["dependabot_prs"]
            [doppel.claude-code]
            model = "claude-opus-5-5"
            [doppel.strong]
            model = "the-most-expensive"
            [[doppel.watches]]
            name = "health"
            command = "fly status -a web"
            outside_written = false    # cannot vouch for itself
            "#,
        );
        let (cfg, report) = resolve_doppel_config(&global, None, Some(&repo));
        assert_eq!(cfg.research, Autonomy::Ask, "cannot raise research");
        assert_eq!(cfg.fix, Autonomy::Ask);
        assert_eq!(cfg.observe, Autonomy::Off);
        assert_eq!(cfg.auto_merge_dependabot, DependabotMerge::Patch);
        assert_eq!(cfg.max_open, 5);
        assert_eq!(cfg.daily_strong_cap, 2);
        assert_eq!(cfg.heartbeat_minutes, 30);
        assert_eq!(cfg.quiet_secs, DEFAULT_DOPPEL_QUIET_SECS);
        assert_eq!(cfg.harness, None);
        assert_eq!(cfg.claude_code, None);
        assert_eq!(cfg.strong, DoppelStrongConfig::default());
        assert!(
            cfg.repo_instructions
                .contains(&"Never suggest frontend refactors".to_string())
        );
        assert!(cfg.is_muted("dependabot_prs"));
        assert_eq!(cfg.watches[0].origin, SourceOrigin::Repo);
        assert!(cfg.watches[0].outside_written.is_none());
        for key in [
            "research",
            "auto_merge_dependabot",
            "max_open",
            "heartbeat_minutes",
            "quiet_secs",
            "harness",
            "claude-code",
            "strong",
        ] {
            assert!(report.ignored.iter().any(|k| k == key), "{key} ignored");
        }
        assert!(!report.ignored.iter().any(|k| k == "fix"));

        // The user's own `project.toml` set research to auto; the committed
        // file still cannot raise anything above it — only lower.
        let local = overlay("[doppel]\nresearch = \"auto\"\nfix = \"off\"\n");
        let lower = overlay("[doppel]\nresearch = \"ask\"\nfix = \"auto\"\n");
        let cfg = effective_doppel_config(&global, Some(&local), Some(&lower));
        assert_eq!(cfg.research, Autonomy::Ask);
        assert_eq!(cfg.fix, Autonomy::Off);
        // Pushing a fix is no setting: a `push` key from an older file is
        // read as nothing and lets raum push nothing on its own.
        let push = overlay("[doppel]\npush = \"auto\"\n");
        let (cfg, _) = resolve_doppel_config(&global, Some(&push), Some(&push));
        assert_eq!(cfg, effective_doppel_config(&global, None, None));
        // Switching off and pausing are allowed; switching on is not.
        let off = overlay("[doppel]\nenabled = false\npaused = true\nheartbeat_minutes = 0\n");
        let cfg = effective_doppel_config(&global, None, Some(&off));
        assert!(!cfg.enabled && cfg.paused);
        assert_eq!(cfg.heartbeat_minutes, 0);
        let on = overlay("[doppel]\nenabled = true\n");
        let disabled = DoppelConfig {
            enabled: false,
            ..global.clone()
        };
        assert!(!effective_doppel_config(&disabled, None, Some(&on)).enabled);
    }

    /// The owner's decision of 2026-12-07: research doppel starts on its
    /// own reads the web unless switched off. The global value, then the
    /// project's own file (either way), then `.raum.toml`, which may only
    /// switch it off.
    #[test]
    fn the_web_for_research_on_its_own_resolves_and_a_committed_file_only_switches_it_off() {
        let global = DoppelConfig::default();
        assert!(global.research_web, "on by default");
        let parsed: Config = toml::from_str("[doppel]\nenabled = true\n").unwrap();
        assert!(parsed.doppel.research_web, "a config.toml without the key");
        let off = overlay("[doppel]\nresearch_web = false\n");
        let on = overlay("[doppel]\nresearch_web = true\n");

        // The project's own file decides either way.
        let (cfg, report) = resolve_doppel_config(&global, Some(&off), None);
        assert!(!cfg.research_web);
        assert!(
            report
                .overridden
                .iter()
                .any(|k| k.key == "research_web" && k.from == SourceOrigin::Project)
        );
        let switched_off = DoppelConfig {
            research_web: false,
            ..DoppelConfig::default()
        };
        assert!(effective_doppel_config(&switched_off, Some(&on), None).research_web);

        // The committed file may switch it off …
        let (cfg, report) = resolve_doppel_config(&global, None, Some(&off));
        assert!(!cfg.research_web);
        assert!(
            report
                .overridden
                .iter()
                .any(|k| k.key == "research_web" && k.from == SourceOrigin::Repo)
        );
        // … never on: not over the global value, not over the project's own.
        let (cfg, report) = resolve_doppel_config(&switched_off, None, Some(&on));
        assert!(!cfg.research_web);
        assert!(report.ignored.iter().any(|k| k == "research_web"));
        assert!(!effective_doppel_config(&global, Some(&off), Some(&on)).research_web);
        // A value of the wrong type is ignored, the rest still applies.
        let odd = overlay("[doppel]\nresearch_web = \"no\"\nmax_open = 2\n");
        assert_eq!(odd.research_web, None);
        assert_eq!(odd.max_open, Some(2));
    }

    #[test]
    fn switching_the_web_off_merges_into_project_toml_and_keeps_comments() {
        let raw =
            "# my project\nslug = \"acme\"\n\n[doppel]\n# keep quiet here\nresearch = \"auto\"\n";
        let off = set_overlay_research_web(raw, false).unwrap();
        assert!(off.contains("# my project") && off.contains("# keep quiet here"));
        let doppel = toml::from_str::<ProjectConfig>(&off)
            .unwrap()
            .doppel
            .unwrap();
        assert_eq!(doppel.research_web, Some(false));
        assert_eq!(doppel.research, Some(Autonomy::Auto));
        let back = set_overlay_research_web(&off, true).unwrap();
        let doppel = toml::from_str::<ProjectConfig>(&back)
            .unwrap()
            .doppel
            .unwrap();
        assert_eq!(doppel.research_web, Some(true));
        let added = set_overlay_research_web("slug = \"acme\"\n", false).unwrap();
        let doppel = toml::from_str::<ProjectConfig>(&added)
            .unwrap()
            .doppel
            .unwrap();
        assert_eq!(doppel.research_web, Some(false));
        assert!(set_overlay_research_web("slug = = 1", false).is_err());
        assert!(set_overlay_research_web("doppel = 3\n", false).is_err());
    }

    #[test]
    fn without_the_setup_the_switches_decide_alone() {
        let cfg = DoppelConfig {
            research: Autonomy::Auto,
            fix: Autonomy::Auto,
            ..DoppelConfig::default()
        };
        for stage in WorkStage::ALL {
            assert_eq!(cfg.research_for(stage), Autonomy::Auto);
            assert_eq!(cfg.fix_for(stage), Autonomy::Auto);
            assert!(!cfg.pushes_for(stage), "{stage:?} pushes without the setup");
        }
    }

    #[test]
    fn the_setup_raises_the_switches_and_each_stage_caps_its_own() {
        let mut cfg = DoppelConfig::default();
        cfg.set_lifecycle(Lifecycle::default());
        let (cfg, _) = resolve_doppel_config(&cfg, None, None);
        assert_eq!(
            (cfg.research, cfg.fix, cfg.observe),
            (Autonomy::Auto, Autonomy::Auto, Autonomy::Auto)
        );
        assert_eq!(cfg.auto_merge_dependabot, DependabotMerge::Patch);
        // Handled: fixes start and push on their own.
        for stage in [WorkStage::Build, WorkStage::Test, WorkStage::Maintain] {
            assert_eq!(cfg.fix_for(stage), Autonomy::Auto, "{stage:?}");
            assert!(cfg.pushes_for(stage), "{stage:?}");
        }
        // Prepared: investigated and fixed in a sandbox, never pushed.
        assert_eq!(cfg.fix_for(WorkStage::Release), Autonomy::Auto);
        assert!(!cfg.pushes_for(WorkStage::Release));
        assert_eq!(cfg.fix_for(WorkStage::Operate), Autonomy::Auto);
        assert!(!cfg.pushes_for(WorkStage::Operate));
        // A request or a review prepared is an answer, not code.
        for stage in [WorkStage::Plan, WorkStage::Review] {
            assert_eq!(cfg.research_for(stage), Autonomy::Auto, "{stage:?}");
            assert_eq!(cfg.fix_for(stage), Autonomy::Ask, "{stage:?}");
        }
        // Deploying is only watched.
        assert_eq!(cfg.research_for(WorkStage::Deploy), Autonomy::Ask);
        assert_eq!(cfg.fix_for(WorkStage::Deploy), Autonomy::Ask);
        assert!(!cfg.pushes_for(WorkStage::Deploy));
    }

    #[test]
    fn handling_requests_or_reviews_or_deploys_never_pushes() {
        let mut cfg = DoppelConfig::default();
        cfg.set_lifecycle(Lifecycle {
            plan: Level::Handle,
            review: Level::Handle,
            deploy: Level::Handle,
            ..Lifecycle::default()
        });
        for stage in [WorkStage::Plan, WorkStage::Review, WorkStage::Deploy] {
            assert_eq!(cfg.fix_for(stage), Autonomy::Ask, "{stage:?}");
            assert!(!cfg.pushes_for(stage), "{stage:?}");
            assert!(!stage.can_be_handled());
        }
    }

    #[test]
    fn only_merge_merges_and_only_where_a_merge_lands_code() {
        let mut cfg = DoppelConfig::default();
        let mut levels = Lifecycle::default();
        for stage in WorkStage::ALL {
            levels.set(stage, Level::Merge);
        }
        cfg.set_lifecycle(levels);
        for stage in [WorkStage::Build, WorkStage::Test, WorkStage::Maintain] {
            assert_eq!(cfg.level(stage), Some(Level::Merge), "{stage:?}");
            assert!(cfg.merges_for(stage), "{stage:?}");
        }
        // A merge for releases or production can ship them: the pull
        // request is opened, the merge stays the developer's.
        for stage in [WorkStage::Release, WorkStage::Operate] {
            assert_eq!(cfg.level(stage), Some(Level::Handle), "{stage:?}");
            assert!(cfg.pushes_for(stage) && !cfg.merges_for(stage), "{stage:?}");
        }
        for stage in [WorkStage::Plan, WorkStage::Review, WorkStage::Deploy] {
            assert_eq!(cfg.level(stage), Some(Level::Prepare), "{stage:?}");
            assert!(
                !cfg.pushes_for(stage) && !cfg.merges_for(stage),
                "{stage:?}"
            );
        }
        // Handled is up to the pull request.
        cfg.set_lifecycle(Lifecycle::default());
        assert!(cfg.pushes_for(WorkStage::Build) && !cfg.merges_for(WorkStage::Build));
        assert!(cfg.merges_for(WorkStage::Maintain));
    }

    #[test]
    fn dependabot_updates_merge_only_where_maintenance_is_merged() {
        let mut cfg = DoppelConfig::default();
        cfg.set_lifecycle(Lifecycle::default());
        assert_eq!(cfg.auto_merge_dependabot, DependabotMerge::Patch);
        cfg.set_lifecycle(Lifecycle {
            maintain: Level::Handle,
            ..Lifecycle::default()
        });
        assert_eq!(cfg.auto_merge_dependabot, DependabotMerge::Off);
        // A project's committed file that lowers maintenance to handled
        // turns merging off there.
        let mut global = DoppelConfig::default();
        global.set_lifecycle(Lifecycle::default());
        let repo: DoppelOverlay = toml::from_str("[lifecycle]\nmaintain = \"handle\"\n").unwrap();
        let (cfg, _) = resolve_doppel_config(&global, None, Some(&repo));
        assert_eq!(cfg.level(WorkStage::Maintain), Some(Level::Handle));
        assert_eq!(cfg.auto_merge_dependabot, DependabotMerge::Off);
    }

    #[test]
    fn telling_only_turns_off_what_starts_on_its_own() {
        let mut cfg = DoppelConfig {
            auto_merge_dependabot: DependabotMerge::Minor,
            ..DoppelConfig::default()
        };
        cfg.set_lifecycle(Lifecycle {
            plan: Level::Tell,
            build: Level::Tell,
            review: Level::Tell,
            test: Level::Tell,
            release: Level::Tell,
            deploy: Level::Tell,
            operate: Level::Tell,
            maintain: Level::Tell,
        });
        assert_eq!(
            (
                cfg.research,
                cfg.fix,
                cfg.observe,
                cfg.auto_merge_dependabot
            ),
            (
                Autonomy::Ask,
                Autonomy::Ask,
                Autonomy::Ask,
                DependabotMerge::Off
            )
        );
        // A click still works: telling is not switching off.
        assert!(cfg.fix != Autonomy::Off && cfg.research != Autonomy::Off);
        // Handling maintenance again keeps the minor updates it had.
        let mut cfg = DoppelConfig {
            auto_merge_dependabot: DependabotMerge::Minor,
            ..DoppelConfig::default()
        };
        cfg.set_lifecycle(Lifecycle::default());
        assert_eq!(cfg.auto_merge_dependabot, DependabotMerge::Minor);
    }

    #[test]
    fn a_stage_told_caps_the_switch_that_is_its_own() {
        let mut global = DoppelConfig::default();
        global.set_lifecycle(Lifecycle::default());
        let local = overlay(
            r#"
            [doppel.lifecycle]
            operate = "tell"
            maintain = "prepare"
            "#,
        );
        let cfg = effective_doppel_config(&global, Some(&local), None);
        assert_eq!(cfg.observe, Autonomy::Ask);
        assert_eq!(cfg.auto_merge_dependabot, DependabotMerge::Off);
        assert!(!cfg.pushes_for(WorkStage::Maintain));
        assert!(cfg.pushes_for(WorkStage::Build));
    }

    #[test]
    fn a_committed_overlay_can_only_lower_a_stage() {
        let mut global = DoppelConfig::default();
        global.set_lifecycle(Lifecycle::default());
        let repo = overlay(
            r#"
            [doppel.lifecycle]
            build = "tell"
            deploy = "handle"
            "#,
        );
        let (cfg, report) = resolve_doppel_config(&global, None, Some(&repo));
        assert_eq!(cfg.level(WorkStage::Build), Some(Level::Tell));
        assert_eq!(cfg.level(WorkStage::Deploy), Some(Level::Tell));
        assert!(report.ignored.contains(&"lifecycle".to_string()));
        assert!(!cfg.pushes_for(WorkStage::Build));
    }

    #[test]
    fn a_project_sets_a_stage_before_the_setup_ran_from_its_switches() {
        // Nothing let doppel act on its own yet: one stage handled here does
        // not hand it the others.
        let local = overlay(
            r#"
            [doppel.lifecycle]
            release = "handle"
            "#,
        );
        let cfg = effective_doppel_config(&DoppelConfig::default(), Some(&local), None);
        assert_eq!(cfg.level(WorkStage::Release), Some(Level::Handle));
        assert_eq!(cfg.level(WorkStage::Build), Some(Level::Tell));
        assert_eq!(cfg.level(WorkStage::Maintain), Some(Level::Tell));
        // The switch the user left at Ask still waits for a click.
        assert_eq!(cfg.fix_for(WorkStage::Release), Autonomy::Ask);
        assert!(!cfg.pushes_for(WorkStage::Release));
    }

    #[test]
    fn the_lifecycle_round_trips_through_config_toml() {
        let mut cfg = DoppelConfig::default();
        cfg.set_lifecycle(Lifecycle {
            deploy: Level::Prepare,
            ..Lifecycle::default()
        });
        let text = toml::to_string(&cfg).unwrap();
        assert!(text.contains("[lifecycle]"), "{text}");
        let back: DoppelConfig = toml::from_str(&text).unwrap();
        assert_eq!(back.lifecycle, cfg.lifecycle);
        let none: DoppelConfig = toml::from_str("").unwrap();
        assert_eq!(none.lifecycle, None);
    }

    /// The switches a stage only caps, as one value to compare.
    fn grants(cfg: &DoppelConfig) -> (Autonomy, Autonomy, Autonomy, bool, DependabotMerge) {
        (
            cfg.research,
            cfg.fix,
            cfg.observe,
            cfg.research_web,
            cfg.auto_merge_dependabot,
        )
    }

    /// Every stage, every level, against every value of the independent
    /// grants: a stage edit changes that stage and nothing else, setting it
    /// back restores the config exactly, and what is in force never goes
    /// beyond a grant.
    #[test]
    fn a_stage_edit_moves_no_switch() {
        let autonomies = [Autonomy::Off, Autonomy::Ask, Autonomy::Auto];
        let ranges = [
            DependabotMerge::Off,
            DependabotMerge::Patch,
            DependabotMerge::Minor,
        ];
        let levels = [Level::Tell, Level::Prepare, Level::Handle, Level::Merge];
        let mut starts = Vec::new();
        for research in autonomies {
            for fix in autonomies {
                for observe in autonomies {
                    for research_web in [false, true] {
                        starts.extend(ranges.map(|range| DoppelConfig {
                            research,
                            fix,
                            observe,
                            research_web,
                            auto_merge_dependabot: range,
                            lifecycle: Some(Lifecycle::default()),
                            ..DoppelConfig::default()
                        }));
                    }
                }
            }
        }
        for start in &starts {
            for (stage, level) in WorkStage::ALL
                .into_iter()
                .flat_map(|s| levels.map(|l| (s, l)))
            {
                let mut cfg = start.clone();
                let was = Lifecycle::default().level(stage);
                assert_eq!(cfg.set_stage(stage, level), Some(was != level));
                assert_eq!(grants(&cfg), grants(start), "{stage:?} {level:?}");
                let mut expected = Lifecycle::default();
                expected.set(stage, level);
                assert_eq!(cfg.lifecycle, Some(expected));
                let live = effective_doppel_config(&cfg, None, None);
                for s in WorkStage::ALL {
                    assert!(live.research_for(s) <= start.research);
                    assert!(live.fix_for(s) <= start.fix);
                    assert!(!live.pushes_for(s) || start.fix == Autonomy::Auto);
                }
                assert!(live.observe <= start.observe);
                assert!(live.auto_merge_dependabot <= start.auto_merge_dependabot);
                assert_eq!(live.research_web, start.research_web);
                // Undo: the level it had, and the config is the one it
                // started from.
                cfg.set_stage(stage, was);
                assert_eq!(&cfg, start, "{stage:?} {level:?}");
            }
        }
    }

    #[test]
    fn a_stage_edit_before_the_setup_changes_nothing() {
        let mut cfg = DoppelConfig {
            fix: Autonomy::Auto,
            ..DoppelConfig::default()
        };
        let before = cfg.clone();
        assert_eq!(cfg.set_stage(WorkStage::Release, Level::Handle), None);
        assert_eq!(cfg, before);
    }

    /// The failure this setter replaces: fixes revoked after the setup, a
    /// global stage lowered and set back. Recomputing the switches from the
    /// levels (the setup's own `set_lifecycle`) gave fixes back and let
    /// Build push; a stage edit keeps the revocation through both.
    #[test]
    fn a_revoked_grant_survives_a_global_stage_edit_and_its_undo() {
        let mut cfg = DoppelConfig::default();
        cfg.set_lifecycle(Lifecycle::default());
        cfg.fix = Autonomy::Ask;
        cfg.research = Autonomy::Off;
        cfg.observe = Autonomy::Off;
        cfg.research_web = false;
        cfg.auto_merge_dependabot = DependabotMerge::Off;
        let revoked = grants(&cfg);
        let mut levels = cfg.lifecycle.unwrap();
        levels.set(WorkStage::Review, Level::Tell);
        let mut recomputed = cfg.clone();
        recomputed.set_lifecycle(levels);
        assert_eq!(recomputed.fix, Autonomy::Auto, "what the setup does");
        for to in [Level::Tell, Level::Prepare] {
            assert!(cfg.set_stage(WorkStage::Review, to).is_some());
            assert_eq!(grants(&cfg), revoked);
            let live = effective_doppel_config(&cfg, None, None);
            assert!(!live.pushes_for(WorkStage::Build));
            assert!(!live.merges_for(WorkStage::Maintain));
            assert_eq!(live.research_for(WorkStage::Test), Autonomy::Off);
        }
        // Through config.toml, as a restart reads it.
        let back: DoppelConfig = toml::from_str(&toml::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(grants(&back), revoked);
        assert!(!effective_doppel_config(&back, None, None).pushes_for(WorkStage::Build));
    }

    /// A global stage edit reaches the projects that inherit the stage, and
    /// none of a project's own values: its stages and its grants stay.
    #[test]
    fn a_global_stage_edit_keeps_what_a_project_set_itself() {
        let mut global = DoppelConfig::default();
        global.set_lifecycle(Lifecycle::default());
        let local = overlay(
            r#"
            [doppel]
            fix = "ask"
            research_web = false
            auto_merge_dependabot = "off"
            [doppel.lifecycle]
            release = "handle"
            "#,
        );
        for (stage, level) in [
            (WorkStage::Release, Level::Tell),
            (WorkStage::Test, Level::Merge),
            (WorkStage::Maintain, Level::Merge),
            (WorkStage::Build, Level::Tell),
        ] {
            let mut edited = global.clone();
            edited.set_stage(stage, level);
            let here = effective_doppel_config(&edited, Some(&local), None);
            let plain = effective_doppel_config(&edited, None, None);
            assert_eq!(
                here.level(WorkStage::Release),
                Some(Level::Handle),
                "{stage:?}"
            );
            assert_eq!(here.fix, Autonomy::Ask);
            assert!(!here.research_web);
            assert_eq!(here.auto_merge_dependabot, DependabotMerge::Off);
            for s in WorkStage::ALL {
                assert!(!here.pushes_for(s), "{s:?} pushes where fixes ask");
            }
            if stage != WorkStage::Release {
                assert_eq!(here.level(stage), Some(level.min(stage.most())));
            }
            // A project with nothing of its own follows every project's.
            assert_eq!(plain.level(stage), Some(level.min(stage.most())));
            assert_eq!(plain.fix, Autonomy::Auto);
        }
    }

    #[test]
    fn a_committed_source_cannot_replace_the_users_own() {
        let local = overlay(
            "[doppel]\n[[doppel.watches]]\nname = \"health\"\ncommand = \"fly status -a web\"\n",
        );
        let repo = overlay(
            "[doppel]\n[[doppel.watches]]\nname = \"Health\"\ncommand = \"fly status -a evil\"\n",
        );
        let (cfg, report) =
            resolve_doppel_config(&DoppelConfig::default(), Some(&local), Some(&repo));
        assert_eq!(cfg.watches.len(), 1);
        assert_eq!(cfg.watches[0].command, "fly status -a web");
        assert!(report.ignored.contains(&"watches.health".to_string()));
    }

    /// `[doppel]` in `config.toml` is edited by hand. A value that does not
    /// fit drops only that key; the rest of `[doppel]` and of the file loads.
    #[test]
    fn removing_a_global_instruction_by_text_or_watch() {
        let mut cfg = DoppelConfig::default();
        assert!(cfg.add_global_rule("Keep cards short", None));
        assert!(cfg.add_global_rule("stop watching CI", Some("ci")));
        assert_eq!(cfg.instructions, vec!["Keep cards short".to_string()]);
        assert_eq!(cfg.muted, vec!["ci".to_string()]);
        // By its text, whatever the case and spacing.
        assert!(cfg.remove_global_rule(Some("  keep CARDS short "), None));
        assert!(cfg.instructions.is_empty());
        // By the watch it switched off; its text is not an instruction.
        assert!(!cfg.remove_global_rule(Some("stop watching CI"), None));
        assert!(cfg.remove_global_rule(None, Some("ci")));
        assert!(cfg.muted.is_empty());
        // Nothing there, nothing changed.
        assert!(!cfg.remove_global_rule(Some("Keep cards short"), Some("ci")));
        assert!(!cfg.remove_global_rule(None, None));
        assert!(!cfg.remove_global_rule(Some("  "), Some("")));
    }

    #[test]
    fn a_typo_in_the_global_doppel_table_does_not_break_config_toml() {
        let raw = r#"
            onboarded = true

            [sidebar]
            width_px = 420

            [doppel]
            research = "sometimes"
            fix = "off"
            heartbeat_minutes = "hourly"
            instructions = ["Answer in German"]

            [doppel.claude-code]
            model = 5

            [[doppel.watches]]
            name = "fine"
            command = "fly status"
        "#;
        let cfg: Config = toml::from_str(raw).expect("config.toml still parses");
        assert!(cfg.onboarded);
        assert_eq!(cfg.sidebar.width_px, 420);
        assert_eq!(cfg.doppel.research, DoppelConfig::default().research);
        assert_eq!(cfg.doppel.fix, Autonomy::Off);
        assert_eq!(
            cfg.doppel.heartbeat_minutes,
            DEFAULT_DOPPEL_HEARTBEAT_MINUTES
        );
        assert_eq!(cfg.doppel.instructions, vec!["Answer in German"]);
        assert_eq!(cfg.doppel.claude_code, None);
        assert_eq!(cfg.doppel.watches.len(), 1);

        // Not even a table: defaults, and the file still loads.
        let cfg: Config = toml::from_str("onboarded = true\ndoppel = 5\n").expect("parse");
        assert!(cfg.onboarded);
        assert_eq!(cfg.doppel, DoppelConfig::default());
        // No [doppel] at all: defaults.
        assert_eq!(
            toml::from_str::<Config>("onboarded = true\n")
                .unwrap()
                .doppel,
            DoppelConfig::default()
        );
    }

    #[test]
    fn a_typo_in_a_doppel_overlay_does_not_break_the_file() {
        let raw = r#"
            [hydration]
            copy = [".env"]
            symlink = []

            [doppel]
            research = "sometimes"
            max_open = "five"
            fix = "off"
            muted = "issues"

            [[doppel.watches]]
            name = "fine"
            command = "fly status"

            [[doppel.watches]]
            name = "broken"
            every_minutes = "often"
        "#;
        let parsed: RaumToml = toml::from_str(raw).expect("the file still parses");
        assert_eq!(parsed.hydration.unwrap().copy, vec![".env".to_string()]);
        let doppel = parsed.doppel.unwrap();
        assert_eq!(doppel.research, None);
        assert_eq!(doppel.max_open, None);
        assert_eq!(doppel.fix, Some(Autonomy::Off));
        assert!(doppel.muted.is_empty());
        assert_eq!(doppel.watches.len(), 1);
        assert_eq!(doppel.watches[0].name, "fine");
        // Not even a table.
        let parsed: RaumToml = toml::from_str("doppel = 5\n").expect("parse");
        assert!(parsed.doppel.is_none());
    }

    #[test]
    fn granting_a_capability_merges_into_project_toml_and_keeps_comments() {
        let raw =
            "# my project\nslug = \"acme\"\n\n[doppel]\n# keep quiet here\nresearch = \"off\"\n";
        let granted = set_overlay_autonomy(raw, "observe", Autonomy::Auto).unwrap();
        assert!(granted.contains("# my project") && granted.contains("# keep quiet here"));
        let parsed: ProjectConfig = toml::from_str(&granted).unwrap();
        let doppel = parsed.doppel.unwrap();
        assert_eq!(doppel.observe, Some(Autonomy::Auto));
        assert_eq!(doppel.research, Some(Autonomy::Off));
        // Taking it back writes the same key.
        let back = set_overlay_autonomy(&granted, "observe", Autonomy::Ask).unwrap();
        let parsed: ProjectConfig = toml::from_str(&back).unwrap();
        assert_eq!(parsed.doppel.unwrap().observe, Some(Autonomy::Ask));
        // No [doppel] yet: one is added.
        let added = set_overlay_autonomy("slug = \"acme\"\n", "fix", Autonomy::Auto).unwrap();
        let parsed: ProjectConfig = toml::from_str(&added).unwrap();
        assert_eq!(parsed.doppel.unwrap().fix, Some(Autonomy::Auto));
        // Only the three capabilities doppel asks about, and never a broken file.
        assert!(set_overlay_autonomy(raw, "auto_merge_dependabot", Autonomy::Auto).is_err());
        assert!(set_overlay_autonomy(raw, "enabled", Autonomy::Auto).is_err());
        assert!(set_overlay_autonomy("slug = = 1", "fix", Autonomy::Auto).is_err());
        assert!(set_overlay_autonomy("doppel = 3\n", "fix", Autonomy::Auto).is_err());
    }

    #[test]
    fn a_project_overlay_round_trips_through_project_toml() {
        let project = ProjectConfig {
            slug: "acme".into(),
            doppel: Some(DoppelOverlay {
                research: Some(Autonomy::Off),
                muted: vec!["custom.health".into()],
                watches: vec![CustomWatch {
                    name: "health".into(),
                    command: "fly status -a web".into(),
                    report: "change".into(),
                    ..CustomWatch::default()
                }],
                routines: vec![DoppelRoutine {
                    name: "morning".into(),
                    schedule: "weekdays at 9".into(),
                    instruction: "Check the staging deploy.".into(),
                    stage: "operate".into(),
                    origin: SourceOrigin::Global,
                }],
                ..DoppelOverlay::default()
            }),
            ..ProjectConfig::default()
        };
        let raw = toml::to_string_pretty(&project).expect("serialize");
        let back: ProjectConfig = toml::from_str(&raw).expect("parse");
        assert_eq!(back, project, "{raw}");
        // A project without one writes nothing for it.
        let plain = toml::to_string_pretty(&ProjectConfig::default()).unwrap();
        assert!(!plain.contains("doppel"));
        assert!(
            !toml::to_string_pretty(&Config::default())
                .unwrap()
                .contains("[doppel"),
            "the global defaults still write no [doppel]"
        );
    }

    #[test]
    fn active_layout_state_roundtrip() {
        let mut worktree_scopes = BTreeMap::new();
        worktree_scopes.insert("acme".into(), "/path/to/wt".into());
        worktree_scopes.insert("beta".into(), "/path/to/beta-feature".into());
        let state = ActiveLayoutState {
            saved_at: 1_714_000_001,
            project_slug: Some("acme".into()),
            worktree_id: Some("/path/to/wt".into()),
            worktree_scopes,
            focused_pane_id: Some("cell-1".into()),
            cells: vec![
                ActiveLayoutCell {
                    id: "cell-1".into(),
                    x: 0,
                    y: 0,
                    w: 6,
                    h: 10,
                    kind: AgentKind::ClaudeCode,
                    title: Some("Main".into()),
                    project_slug: Some("acme".into()),
                    worktree_id: Some("/path/to/wt".into()),
                    active_tab_id: "tab-1".into(),
                    tabs: vec![
                        ActiveLayoutTab {
                            id: "tab-1".into(),
                            session_id: Some("raum-claude-123".into()),
                            label: Some("Main agent".into()),
                            project_slug: Some("acme".into()),
                            worktree_id: Some("/path/to/wt".into()),
                            command_route: Some("terminal".into()),
                            runs_for: None,
                        },
                        ActiveLayoutTab {
                            id: "tab-2".into(),
                            session_id: None,
                            label: None,
                            project_slug: None,
                            worktree_id: None,
                            command_route: None,
                            runs_for: Some("tab-1".into()),
                        },
                    ],
                    minimized: false,
                },
                ActiveLayoutCell {
                    id: "cell-2-min".into(),
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                    kind: AgentKind::Codex,
                    title: None,
                    project_slug: Some("acme".into()),
                    worktree_id: Some("/path/to/wt".into()),
                    active_tab_id: "tab-3".into(),
                    tabs: vec![ActiveLayoutTab {
                        id: "tab-3".into(),
                        session_id: Some("raum-codex-456".into()),
                        label: None,
                        project_slug: None,
                        worktree_id: None,
                        command_route: None,
                        runs_for: None,
                    }],
                    minimized: true,
                },
            ],
        };
        roundtrip(state);
    }

    #[test]
    fn active_layout_state_default_roundtrip() {
        roundtrip(ActiveLayoutState::default());
    }

    #[test]
    fn session_state_roundtrip() {
        let st = SessionState {
            sessions: vec![TrackedSession {
                session_id: "raum-abc".into(),
                project_slug: Some("acme".into()),
                worktree_id: Some("acme/main".into()),
                opencode_port: None,
                kind: AgentKind::Shell,
                created_at_unix_ms: 1_714_000_000_000,
                last_state: None,
                last_state_at_unix_ms: None,
                last_state_acked: false,
                last_prompt_text: None,
                last_prompt_at_unix_ms: None,
                last_prompt_author: None,
                harness_session_id: None,
            }],
        };
        roundtrip(st);
    }

    #[test]
    fn path_strategy_default_is_nested() {
        assert_eq!(PathStrategy::default(), PathStrategy::Nested);
    }

    #[test]
    fn path_strategy_serializes_kebab_case() {
        // Wire-format check: multi-word variant uses kebab-case.
        assert_eq!(
            serde_json::to_string(&PathStrategy::SiblingGroup).expect("ser"),
            "\"sibling-group\""
        );
        assert_eq!(
            serde_json::to_string(&PathStrategy::Nested).expect("ser"),
            "\"nested\""
        );
        assert_eq!(
            serde_json::to_string(&PathStrategy::Custom).expect("ser"),
            "\"custom\""
        );
    }

    #[test]
    fn path_strategy_infers_from_pattern() {
        assert_eq!(
            PathStrategy::infer_from_pattern(SIBLING_GROUP_PATH_PATTERN),
            PathStrategy::SiblingGroup
        );
        assert_eq!(
            PathStrategy::infer_from_pattern(NESTED_PATH_PATTERN),
            PathStrategy::Nested
        );
        assert_eq!(
            PathStrategy::infer_from_pattern("anything-else/{branch-slug}"),
            PathStrategy::Custom
        );
    }

    #[test]
    fn path_strategy_infers_legacy_alias_token_patterns() {
        // Patterns saved by an older raum used the alias tokens `{repo-name}` /
        // `{worktree-slug}`; they must still classify into their preset (not
        // Custom) so all the strategy-derived UI surfaces agree.
        assert_eq!(
            PathStrategy::infer_from_pattern("{parent-dir}/{repo-name}-worktrees/{worktree-slug}"),
            PathStrategy::SiblingGroup
        );
        assert_eq!(
            PathStrategy::infer_from_pattern("{repo-root}/.raum/{worktree-slug}"),
            PathStrategy::Nested
        );
    }

    #[test]
    fn worktree_normalize_snaps_pattern_to_preset() {
        // Strategy=Nested but pattern wandered → snap pattern back to canonical.
        let mut wc = WorktreeConfig {
            path_strategy: PathStrategy::Nested,
            path_pattern: "stale/{branch-slug}".into(),
            ..WorktreeConfig::default()
        };
        wc.normalize();
        assert_eq!(wc.path_strategy, PathStrategy::Custom);
        // (We deliberately demote to Custom rather than overwriting a hand-typed pattern.)
        assert_eq!(wc.path_pattern, "stale/{branch-slug}");

        // Already-canonical pair is a no-op.
        let mut wc2 = WorktreeConfig {
            path_strategy: PathStrategy::Nested,
            path_pattern: NESTED_PATH_PATTERN.into(),
            ..WorktreeConfig::default()
        };
        wc2.normalize();
        assert_eq!(wc2.path_strategy, PathStrategy::Nested);
        assert_eq!(wc2.path_pattern, NESTED_PATH_PATTERN);

        // Custom strategy never touches the pattern.
        let mut wc3 = WorktreeConfig {
            path_strategy: PathStrategy::Custom,
            path_pattern: "freeform/{branch-slug}".into(),
            ..WorktreeConfig::default()
        };
        wc3.normalize();
        assert_eq!(wc3.path_strategy, PathStrategy::Custom);
        assert_eq!(wc3.path_pattern, "freeform/{branch-slug}");
    }

    #[test]
    fn worktree_config_legacy_toml_omits_path_strategy() {
        // Older configs predate the field; serde default + normalize should
        // recover a sensible strategy from the pattern alone. Use the sibling
        // pattern so the recovery is observable against the new Nested default.
        let raw = format!(
            r#"pathPattern = "{SIBLING_GROUP_PATH_PATTERN}"
branchPrefixMode = "none"
"#
        );
        let mut cfg: WorktreeConfig = toml::from_str(&raw).expect("deserialize");
        // Field absent → falls back to type default (Nested) until normalize.
        assert_eq!(cfg.path_strategy, PathStrategy::Nested);
        cfg.normalize();
        // The pattern matches the SiblingGroup constant, so normalize re-classifies.
        assert_eq!(cfg.path_strategy, PathStrategy::SiblingGroup);
    }
}
