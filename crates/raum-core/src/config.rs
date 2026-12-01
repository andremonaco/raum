//! TOML-backed config types. Filled out by §2.1; consumed everywhere.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use toml::Value;

use crate::agent::{AgentKind, AgentState};
use crate::harness::launch::ModelOverride;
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
pub const DEFAULT_COALESCE_INTERVAL_MS: u64 = 12;
pub const DEFAULT_COALESCE_BYTES: usize = 16 * 1024;
/// Silence fallback threshold. Applied to every live session as the
/// backstop for `Working -> Idle` when a deterministic turn-end signal
/// is missed. The value is deliberately generous so a silent think
/// doesn't get flipped to Idle too early.
pub const DEFAULT_SILENCE_THRESHOLD_MS: u64 = 10_000;
pub const DEFAULT_DEBOUNCE_MS: u64 = 500;
pub const XTERM_SCROLLBACK_LINES: u32 = 100_000;
pub const QUICKFIRE_HISTORY_LIMIT: usize = 100;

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
    pub rendering: RenderingConfig,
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
    #[serde(skip_serializing_if = "PullRequestsConfig::is_default")]
    pub pull_requests: PullRequestsConfig,
    #[serde(skip_serializing_if = "DoppelConfig::is_default")]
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
            rendering: RenderingConfig::default(),
            appearance: AppearanceConfig::default(),
            notifications: NotificationsConfig::default(),
            sidebar: SidebarConfig::default(),
            keybindings: Keybindings::default(),
            harnesses: HarnessesConfig::default(),
            updater: UpdaterConfig::default(),
            projects: ProjectsConfig::default(),
            terminals: TerminalsConfig::default(),
            commit: CommitConfig::default(),
            pull_requests: PullRequestsConfig::default(),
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

/// `[pull_requests]` — what raum does around a worktree's pull request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PullRequestsConfig {
    pub review_gate: ReviewGateConfig,
}

impl PullRequestsConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

pub const DEFAULT_GATE_TIMEOUT_MINUTES: u32 = 30;

/// Commit-status context the gate publishes under. Fixed, so a branch
/// protection rule can name it as a required check.
pub const REVIEW_GATE_STATUS_CONTEXT: &str = "raum/review-gate";

/// `[pull_requests.review_gate]` — the automatic review every pull request
/// goes through before raum lets it merge. Off by default: it spawns agent
/// runs, which cost money, so the user opts in once. Only ever active while
/// the GitHub integration is (`gh` installed and logged in).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReviewGateConfig {
    pub enabled: bool,
    /// Unix seconds of the moment the gate was switched on. Pull requests
    /// opened before it are exempt, so flipping the toggle never starts a
    /// review for every open PR at once.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled_at_unix: Option<u64>,
    /// Mirror the verdict to GitHub as a commit status
    /// ([`REVIEW_GATE_STATUS_CONTEXT`]) so it shows in `gh pr checks` and can
    /// be made a required check.
    pub publish_status: bool,
    /// Review again when new commits land on an already reviewed PR.
    pub rerun_on_push: bool,
    /// Per-reviewer wall-clock limit.
    pub timeout_minutes: u32,
    /// Run in order, one after the other, in the PR's worktree.
    pub reviewers: Vec<GateReviewer>,
}

impl Default for ReviewGateConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            enabled_at_unix: None,
            publish_status: true,
            rerun_on_push: true,
            timeout_minutes: DEFAULT_GATE_TIMEOUT_MINUTES,
            reviewers: default_gate_reviewers(),
        }
    }
}

impl ReviewGateConfig {
    /// The reviewers a run actually executes.
    pub fn active_reviewers(&self) -> impl Iterator<Item = &GateReviewer> {
        self.reviewers.iter().filter(|r| r.is_runnable())
    }

    /// Enabled *and* has something to run. A gate without reviewers gates
    /// nothing rather than blocking every merge forever.
    pub fn is_active(&self) -> bool {
        self.enabled && self.active_reviewers().next().is_some()
    }
}

/// What a reviewer is allowed to do with the pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GateRole {
    /// raum's ship routine: review, fix what is wrong, commit and push.
    Ship,
    /// Read-only second opinion. The safe default for anything unspecified.
    #[default]
    Review,
}

/// One reviewer of the gate. Deliberately harness-agnostic: a reviewer is a
/// *role*, and raum supplies the instructions and the headless invocation for
/// whichever harness runs it.
///
/// * `harness` unset means "whatever the user has": the first installed
///   harness that an earlier reviewer of the same run is not already using,
///   so two automatic reviewers land on two different harnesses when two are
///   installed.
/// * `prompt` empty means raum's built-in instructions for `role`
///   (`review::gate::SHIP_PROMPT` / `REVIEW_PROMPT`). A custom prompt may be a
///   slash command or prose and may use `{number}`, `{title}`, `{url}`,
///   `{branch}` and `{base}`.
/// * `flags` unset means raum's built-in permissions for that harness and
///   role (`review::gate::default_flags`). A custom string replaces them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GateReviewer {
    pub id: String,
    pub label: String,
    pub role: GateRole,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<AgentKind>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flags: Option<String>,
    pub enabled: bool,
}

impl Default for GateReviewer {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            role: GateRole::default(),
            harness: None,
            prompt: String::new(),
            flags: None,
            enabled: true,
        }
    }
}

pub const DEFAULT_DOPPEL_MAX_OPEN: u32 = 5;
pub const DEFAULT_DOPPEL_QUIET_SECS: u32 = 45;
/// Background looks per day across all projects. A look costs about a
/// cent; an active project gets most of them.
pub const DEFAULT_DOPPEL_DAILY_RUN_CAP: u32 = 96;
pub const DEFAULT_DOPPEL_DAILY_STRONG_CAP: u32 = 6;
pub const DEFAULT_DOPPEL_HEARTBEAT_MINUTES: u32 = 30;
/// The timed "ideas" look is off by default: proactive research is the
/// scouts' job and follows a project's tempo, not a calendar.
pub const DEFAULT_DOPPEL_IDEAS_DAYS: u32 = 0;
pub const DEFAULT_DOPPEL_DAILY_SCOUT_CAP: u32 = 12;

/// How much Doppel may do on its own for one capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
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

/// Which Dependabot pull requests Doppel may merge by itself once every
/// check is green.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DependabotMerge {
    #[default]
    Off,
    /// Patch bumps only (`1.2.3 → 1.2.4`).
    Patch,
    /// Patch and minor bumps (`1.2.3 → 1.3.0`).
    Minor,
}

/// The stronger agent Doppel dispatches for research and fixes. Unset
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

/// Doppel — the developer's second self: a background agent per project
/// that watches sessions and connected services, keeps a ledger of what
/// nobody is handling, answers in its own thread and may dispatch stronger
/// agents (see `crate::doppel`). On by default (opt-out); it spends harness
/// quota, so the UI says so and offers the switch.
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
    /// Seconds of quiet after a session finishes before Doppel looks.
    pub quiet_secs: u32,
    /// Triage looks per rolling 24 h across all projects; each project gets
    /// a share by its tempo (`doppel::tempo::budget_share`).
    pub daily_run_cap: u32,
    /// Stronger-agent (research) runs per project per rolling 24 h.
    pub daily_strong_cap: u32,
    /// Cheap online research scouts per rolling 24 h, across all projects.
    /// `0` switches dependency scouting off.
    pub daily_scout_cap: u32,
    /// Doppel backs off when this much of the user's plan is used (percent
    /// of the fullest window, as the harness itself reports it): above it,
    /// only urgent things and what the user asks for run. `0` = never back
    /// off.
    pub plan_ceiling_percent: u32,
    /// Minutes between heartbeats (watches) per project. `0` = no heartbeat;
    /// Doppel then only looks after finished turns.
    pub heartbeat_minutes: u32,
    /// Days between "how could this project be better" looks. `0` = never.
    pub ideas_days: u32,
    /// May Doppel dispatch a read-only investigation by the stronger agent?
    pub research: Autonomy,
    /// May Doppel dispatch the stronger agent to change code in a worktree
    /// and open a pull request?
    pub fix: Autonomy,
    /// May Doppel run the read-only probes it proposes against the
    /// project's infrastructure? `ask` = each probe waits for one click.
    pub observe: Autonomy,
    /// May Doppel merge green Dependabot pull requests?
    pub auto_merge_dependabot: DependabotMerge,
    /// Standing instructions that apply to every project.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub instructions: Vec<String>,
    /// Watches switched off in every project (names from `doppel::WATCHES`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub muted: Vec<String>,
    #[serde(skip_serializing_if = "DoppelStrongConfig::is_default")]
    pub strong: DoppelStrongConfig,
}

impl Default for DoppelConfig {
    fn default() -> Self {
        Self {
            enabled: true,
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
            ideas_days: DEFAULT_DOPPEL_IDEAS_DAYS,
            // Everything that spends the stronger model waits for a click
            // unless the user opts in: Doppel is on by default, so its
            // defaults must stay cheap.
            research: Autonomy::Ask,
            fix: Autonomy::Ask,
            observe: Autonomy::Ask,
            auto_merge_dependabot: DependabotMerge::Off,
            instructions: Vec::new(),
            muted: Vec::new(),
            strong: DoppelStrongConfig::default(),
        }
    }
}

impl GateReviewer {
    pub fn is_runnable(&self) -> bool {
        self.enabled && self.harness != Some(AgentKind::Shell) && !self.id.trim().is_empty()
    }
}

/// Out of the box, for any harness: one reviewer ships (reviews, fixes,
/// pushes), then a second one gives a read-only opinion — on a different
/// harness when the user has two.
pub fn default_gate_reviewers() -> Vec<GateReviewer> {
    vec![
        GateReviewer {
            id: "ship".to_string(),
            label: "Ship".to_string(),
            role: GateRole::Ship,
            ..GateReviewer::default()
        },
        GateReviewer {
            id: "second-opinion".to_string(),
            label: "Second opinion".to_string(),
            role: GateRole::Review,
            ..GateReviewer::default()
        },
    ]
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
    /// known watch, is switched off everywhere. Returns whether anything
    /// changed.
    pub fn add_global_rule(&mut self, text: &str, watch: Option<&str>) -> bool {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut changed = false;
        if let Some(watch) = watch.filter(|w| crate::doppel::WATCHES.contains(w)) {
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderingConfig {
    pub webgl_on_linux: bool,
}

/// Cosmetic / chrome-only preferences. Kept separate from `RenderingConfig`
/// (which gates GPU paths) because these knobs are purely visual and don't
/// affect terminal rendering correctness.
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
    /// Fade the first and last user prompt over each agent pane as a
    /// glanceable banner. Hides on any mouse movement. Default: on.
    #[serde(default = "default_show_prompt_overlay")]
    pub show_prompt_overlay: bool,
}
pub const DEFAULT_THEME_ID: &str = "raum-default-dark";

fn default_theme_id() -> String {
    DEFAULT_THEME_ID.to_string()
}

fn default_show_prompt_overlay() -> bool {
    true
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            theme_id: DEFAULT_THEME_ID.to_string(),
            custom_theme_path: None,
            show_prompt_overlay: true,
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
            unknown: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HydrationManifest {
    pub copy: Vec<String>,
    pub symlink: Vec<String>,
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

/// `state/quickfire-history.toml` — bounded ring of recent quick-fire commands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickfireHistory {
    pub entries: Vec<String>,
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
}

impl QuickfireHistory {
    /// Push a new entry to the front, dedupe, and truncate to `QUICKFIRE_HISTORY_LIMIT`.
    pub fn push(&mut self, command: String) {
        if command.trim().is_empty() {
            return;
        }
        self.entries.retain(|e| e != &command);
        self.entries.insert(0, command);
        if self.entries.len() > QUICKFIRE_HISTORY_LIMIT {
            self.entries.truncate(QUICKFIRE_HISTORY_LIMIT);
        }
    }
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

    /// The gate spawns paid agent runs, so it must never switch itself on —
    /// and an untouched gate must not leak a `[pull_requests]` table into
    /// every user's config.toml.
    #[test]
    fn review_gate_is_off_and_invisible_by_default() {
        let gate = ReviewGateConfig::default();
        assert!(!gate.enabled);
        assert!(!gate.is_active());
        let ids: Vec<&str> = gate.reviewers.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["ship", "second-opinion"]);
        // Agnostic by default: no harness, prompt or flags are pinned.
        for reviewer in &gate.reviewers {
            assert_eq!(reviewer.harness, None);
            assert!(reviewer.prompt.is_empty() && reviewer.flags.is_none());
        }
        assert_eq!(gate.reviewers[0].role, GateRole::Ship);
        assert_eq!(gate.reviewers[1].role, GateRole::Review);
        let raw = toml::to_string_pretty(&Config::default()).expect("serialize");
        assert!(!raw.contains("pull_requests"), "raw was:\n{raw}");
    }

    #[test]
    fn review_gate_roundtrips_and_keeps_an_emptied_reviewer_list() {
        let mut cfg = Config::default();
        cfg.pull_requests.review_gate.enabled = true;
        cfg.pull_requests.review_gate.enabled_at_unix = Some(1_800_000_000);
        roundtrip(cfg.clone());

        // Removing every reviewer is a choice, not a missing key: the
        // defaults must not grow back on the next load.
        cfg.pull_requests.review_gate.reviewers.clear();
        let raw = toml::to_string_pretty(&cfg).expect("serialize");
        let back: Config = toml::from_str(&raw).expect("deserialize");
        assert!(back.pull_requests.review_gate.reviewers.is_empty());
        assert!(!back.pull_requests.review_gate.is_active());
    }

    #[test]
    fn review_gate_needs_a_runnable_reviewer_to_be_active() {
        let mut gate = ReviewGateConfig {
            enabled: true,
            ..ReviewGateConfig::default()
        };
        assert!(gate.is_active());
        for reviewer in &mut gate.reviewers {
            reviewer.enabled = false;
        }
        assert!(!gate.is_active());
        gate.reviewers[0].enabled = true;
        assert!(gate.is_active());
        gate.reviewers[0].harness = Some(AgentKind::Shell);
        assert!(!gate.is_active());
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
            }),
            worktree: Some(WorktreeConfig {
                path_pattern: "{parent-dir}/wt/{branch-slug}".into(),
                branch_prefix_mode: BranchPrefixMode::Username,
                branch_prefix_custom: None,
                ..WorktreeConfig::default()
            }),
            agent_defaults: None,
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
            show_prompt_overlay: false,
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
        assert!(parsed.show_prompt_overlay);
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
                        },
                        ActiveLayoutTab {
                            id: "tab-2".into(),
                            session_id: None,
                            label: None,
                            project_slug: None,
                            worktree_id: None,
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
                harness_session_id: None,
            }],
        };
        roundtrip(st);
    }

    #[test]
    fn quickfire_history_push_dedupes_and_bounds() {
        let mut h = QuickfireHistory::default();
        h.push("ls -la".into());
        h.push("git status".into());
        h.push("ls -la".into()); // dedupe to front
        assert_eq!(h.entries, vec!["ls -la".to_string(), "git status".into()]);

        for i in 0..(QUICKFIRE_HISTORY_LIMIT + 10) {
            h.push(format!("cmd {i}"));
        }
        assert_eq!(h.entries.len(), QUICKFIRE_HISTORY_LIMIT);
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

    #[test]
    fn quickfire_history_ignores_empty() {
        let mut h = QuickfireHistory::default();
        h.push("   ".into());
        assert!(h.entries.is_empty());
    }
}
