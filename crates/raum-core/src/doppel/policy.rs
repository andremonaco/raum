//! What doppel may do on its own, decided in one place.
//!
//! [`decide`] answers for one action in one project: it runs on its own
//! ([`Verdict::Automatic`]), waits for the owner ([`Verdict::Owner`]), is
//! held back for now ([`Verdict::Deferred`]) or is not doppel's to do at
//! all ([`Verdict::Unavailable`]), with every reason that holds it and where
//! each comes from. [`view`] is the same answer for every stage and action:
//! the setup's review, a chat answer to "what do you handle?" and execution
//! read the same thing. Code calls [`decide`] again right before each
//! autonomous step with what it reads then; the specific guards
//! (`dispatch::auto_fix_refusal`, `publish::merge_refusal`, the merge range,
//! the daily caps) still run beside it, so the decision only ever adds a
//! reason to wait.
//!
//! The verdict for a stage comes from the setting methods
//! ([`DoppelConfig::research_for`], [`DoppelConfig::fix_for`],
//! [`DoppelConfig::pushes_for`], [`DoppelConfig::merges_for`]); this module
//! explains it and adds what those do not know: the item, the installed
//! agents, the budget, unreadable files and pauses. A stage a goal started
//! in and the stage of the action itself both constrain it
//! ([`Subject::stages`]): the most restrictive answer wins.
//!
//! The setup's edits are reviewed before they are saved. [`preview`] turns a
//! draft into a typed diff of one scope (every project, or one project's own
//! exceptions) with its consequences per project and a revision of
//! everything the review showed; [`apply_global`], [`apply_overlay`] and
//! [`apply_project_toml`] write exactly that diff, and [`undo`] puts back
//! only what is still as the save left it. A stage edit never rewrites an
//! independent grant (`research`, `research_web`, `fix`, `observe`,
//! `auto_merge_dependabot`): a grant changes only where the draft names it,
//! and a preset raises one only on a first setup and only from its default,
//! never from a revocation. The budget ([`Budget`]: the plan threshold and
//! the daily spending limit) is every project's: a draft of every project's
//! settings may set it, checked against [`BudgetField::max`], and the review
//! lists it apart ([`BudgetChange`], written by [`apply_budget`]).
//!
//! Pure: no I/O. `src-tauri`'s `commands/doppel/policy.rs` reads the files,
//! the ledger and the live gates, and holds the config lock across a save.

use std::fmt::{self, Write as _};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::{
    Autonomy, DependabotMerge, DoppelConfig, DoppelOverlay, Level, Lifecycle, LifecycleOverlay,
    WorkStage, effective_doppel_config, set_overlay_lifecycle,
};
use crate::doppel::knowledge::{LogTarget, Probe, ProbeStatus};

#[cfg(test)]
mod tests;

// ---- what is decided --------------------------------------------------------

/// Something doppel does on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// A read-only investigation by the stronger agent.
    Investigate,
    /// The web, in an investigation doppel starts on its own. One the owner
    /// clicks always may use it.
    WebResearch,
    /// A fix committed in a sandboxed worktree that cannot push.
    Fix,
    /// raum pushing doppel's own fix and opening its pull request.
    Push,
    /// Merging the pull request of doppel's own fix once it is green.
    MergeFix,
    /// Merging green Dependabot updates within the allowed range.
    MergeUpdates,
    /// Running one read-only health check the owner allowed.
    Probe,
    /// Counting the errors of one log target the owner allowed.
    ReadLogs,
}

impl Action {
    pub const ALL: [Self; 8] = [
        Self::Investigate,
        Self::WebResearch,
        Self::Fix,
        Self::Push,
        Self::MergeFix,
        Self::MergeUpdates,
        Self::Probe,
        Self::ReadLogs,
    ];
    /// What each stage of the work decides for itself.
    pub const PER_STAGE: [Self; 5] = [
        Self::Investigate,
        Self::WebResearch,
        Self::Fix,
        Self::Push,
        Self::MergeFix,
    ];
    /// What the project's settings decide once for every stage.
    pub const PER_PROJECT: [Self; 3] = [Self::MergeUpdates, Self::Probe, Self::ReadLogs];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Investigate => "investigate",
            Self::WebResearch => "web_research",
            Self::Fix => "fix",
            Self::Push => "push",
            Self::MergeFix => "merge_fix",
            Self::MergeUpdates => "merge_updates",
            Self::Probe => "probe",
            Self::ReadLogs => "read_logs",
        }
    }

    /// What it is, in a sentence: "fixes wait for a click".
    #[must_use]
    pub fn what(self) -> &'static str {
        match self {
            Self::Investigate => "investigations",
            Self::WebResearch => "the web in its own investigations",
            Self::Fix => "fixes in a sandbox",
            Self::Push => "pushing its fixes and opening pull requests",
            Self::MergeFix => "merging its own fixes",
            Self::MergeUpdates => "merging dependency updates",
            Self::Probe => "the health checks you allowed",
            Self::ReadLogs => "error counts from the logs you allowed",
        }
    }
}

/// How an action goes. Ordered from least to most, which is how the
/// reasons of one decision combine: the lowest wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Not doppel's to do here, not even on a click (switched off, a stage
    /// it never merges in, a check the owner refused, no agent that can be
    /// kept from pushing).
    Unavailable,
    /// Waits for the owner: a click, an Allow, an approval.
    Owner,
    /// Would run on its own; something that passes holds it now (the
    /// budget, the plan, a pause, a file that does not read).
    Deferred,
    /// Runs on its own.
    Automatic,
}

impl Verdict {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Owner => "owner",
            Self::Deferred => "deferred",
            Self::Automatic => "automatic",
        }
    }

    fn of(autonomy: Autonomy) -> Self {
        match autonomy {
            Autonomy::Off => Self::Unavailable,
            Autonomy::Ask => Self::Owner,
            Autonomy::Auto => Self::Automatic,
        }
    }

    /// It runs without the owner, now or once a live gate passes.
    #[must_use]
    pub fn on_its_own(self) -> bool {
        self >= Self::Deferred
    }
}

/// Where what holds an action comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetBy {
    /// `[doppel]` in `config.toml`: every project.
    Global,
    /// `[doppel]` in the project's own `project.toml`.
    Project,
    /// `[doppel]` in the repository's committed `.raum.toml`.
    Repo,
    /// The levels the older switches amount to, where the setup never set
    /// this stage.
    Legacy,
    /// A rule of doppel's, the same for everyone.
    Rule,
    /// The card or fix it is about: where it came from, what the owner said
    /// about it.
    Item,
    /// The project's own state in doppel: its switch in Settings → doppel,
    /// the checks and logs the owner allowed or refused.
    Ledger,
    /// How things stand now: the budget, the plan, the installed agents,
    /// today's count, a red default branch.
    Live,
}

impl SetBy {
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Self::Global => "every project's setting",
            Self::Project => "this project's own setting",
            Self::Repo => "the repository's .raum.toml",
            Self::Legacy => "your settings from before the setup",
            Self::Rule => "always",
            Self::Item => "this item",
            Self::Ledger => "your answer in this project",
            Self::Live => "right now",
        }
    }
}

/// Why an action does not simply run. Stable: the frontend and tests match
/// on these names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    DoppelOff,
    ProjectOff,
    UnknownProject,
    /// A settings file that could decide this does not read.
    Unreadable,
    Paused,
    /// The setup never set this stage: nothing is pushed or merged on its
    /// own there.
    NoStages,
    /// The action names no stage of the work.
    NoStage,
    ResearchOff,
    ResearchAsk,
    WebOff,
    FixOff,
    FixAsk,
    ObserveOff,
    StageTell,
    /// Requests, reviews and deploys: at most prepared.
    StagePreparesOnly,
    StageBelowHandle,
    /// Plan, review, release, deploy and operate are never merged.
    StageNeverMerges,
    StageBelowMerge,
    UpdateRangeOff,
    WatchMuted,
    NoIsolatedWorker,
    OutsideText,
    WebInformed,
    Declined,
    NotNow,
    TakenOver,
    /// It changes what always asks (CI, publishing, agent instructions,
    /// hooks, doppel's own files).
    AsksFirst,
    /// The owner's Allow pushed it: no provenance for a merge of its own.
    PushedOnApproval,
    /// Nothing shows raum pushed it on its own.
    PushUnknown,
    BudgetSpent,
    PlanNearlyUsed,
    DailyCap,
    BranchRed,
    CheckUnapproved,
    CheckDenied,
    CheckPaused,
    CheckMissing,
    /// The settings hold it back and no more specific reason applies.
    Withheld,
}

impl Code {
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            Self::DoppelOff => "doppel is off",
            Self::ProjectOff => "doppel is off for this project",
            Self::UnknownProject => "the project is gone",
            Self::Unreadable => "a settings file could not be read",
            Self::Paused => "doppel is paused here",
            Self::NoStages => "the setup has not set this stage",
            Self::NoStage => "it belongs to no stage of the work",
            Self::ResearchOff => "investigations are switched off",
            Self::ResearchAsk => "investigations wait for a click",
            Self::WebOff => "its own investigations stay off the web",
            Self::FixOff => "fixes are switched off",
            Self::FixAsk => "fixes wait for a click",
            Self::ObserveOff => "health checks are switched off",
            Self::StageTell => "the stage is set to Tell me",
            Self::StagePreparesOnly => "doppel at most prepares this stage",
            Self::StageBelowHandle => "the stage is not set to Handle it",
            Self::StageNeverMerges => "doppel never merges in this stage",
            Self::StageBelowMerge => "the stage is not set to Merge it",
            Self::UpdateRangeOff => "no update range is allowed",
            Self::WatchMuted => "that watch is switched off",
            Self::NoIsolatedWorker => "no installed agent can run a fix that cannot push",
            Self::OutsideText => "it came from text written outside the project",
            Self::WebInformed => "its investigation could read web pages",
            Self::Declined => "you said no to it",
            Self::NotNow => "you said not now",
            Self::TakenOver => "you took it over",
            Self::AsksFirst => "it changes something that always asks",
            Self::PushedOnApproval => "it was pushed on your Allow",
            Self::PushUnknown => "nothing shows raum pushed it on its own",
            Self::BudgetSpent => "today's budget is spent",
            Self::PlanNearlyUsed => "your plan is nearly used up",
            Self::DailyCap => "today's limit is reached",
            Self::BranchRed => "something is failing on the default branch or in a deploy",
            Self::CheckUnapproved => "you have not allowed it yet",
            Self::CheckDenied => "you said no to it",
            Self::CheckPaused => "it reads log lines, so it no longer runs",
            Self::CheckMissing => "it is no longer there",
            Self::Withheld => "the settings hold it back",
        }
    }
}

/// One thing that holds an action, where it is set and how far it holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reason {
    pub code: Code,
    pub by: SetBy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<WorkStage>,
    /// The most this reason lets the action be.
    pub caps: Verdict,
}

impl Reason {
    /// "fixes wait for a click (this project's own setting)".
    #[must_use]
    pub fn text(self) -> String {
        match self.by {
            SetBy::Rule | SetBy::Item | SetBy::Live => self.code.text().to_string(),
            by => format!("{} ({})", self.code.text(), by.text()),
        }
    }
}

/// What doppel may do about one action, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub action: Action,
    pub verdict: Verdict,
    /// Everything that holds it, most restrictive first. Empty when it runs
    /// on its own.
    pub reasons: Vec<Reason>,
    /// What it would be with an agent installed that can run a fix that
    /// cannot push, where that is what holds it: a grant that becomes
    /// active upon installing one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with_worker: Option<Verdict>,
}

impl Decision {
    #[must_use]
    pub fn automatic(&self) -> bool {
        self.verdict == Verdict::Automatic
    }

    /// Why it does not run on its own now, in words; `None` when it does.
    #[must_use]
    pub fn refusal(&self) -> Option<String> {
        if self.automatic() {
            return None;
        }
        let why: Vec<String> = self.reasons.iter().map(|r| r.text()).collect();
        Some(if why.is_empty() {
            Code::Withheld.text().to_string()
        } else {
            why.join("; ")
        })
    }
}

// ---- what it is decided from -------------------------------------------------

/// Which file each setting in force for a project comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sources {
    pub enabled: SetBy,
    pub paused: Option<SetBy>,
    pub research: SetBy,
    pub research_web: SetBy,
    pub fix: SetBy,
    pub observe: SetBy,
    pub auto_merge_dependabot: SetBy,
    /// Per stage in [`WorkStage::ALL`] order; `None` where no level is in
    /// force (the setup never ran and nothing set one).
    pub stages: [Option<SetBy>; 8],
}

impl Default for Sources {
    fn default() -> Self {
        Self {
            enabled: SetBy::Global,
            paused: None,
            research: SetBy::Global,
            research_web: SetBy::Global,
            fix: SetBy::Global,
            observe: SetBy::Global,
            auto_merge_dependabot: SetBy::Global,
            stages: [None; 8],
        }
    }
}

fn stage_index(stage: WorkStage) -> usize {
    WorkStage::ALL
        .iter()
        .position(|s| *s == stage)
        .unwrap_or_default()
}

impl Sources {
    /// Where each setting in force for a project comes from: the global
    /// `[doppel]`, the project's own, the committed one (only ever lower),
    /// or the older switches where no setup set a stage.
    #[must_use]
    pub fn of(
        global: &DoppelConfig,
        local: Option<&DoppelOverlay>,
        repo: Option<&DoppelOverlay>,
    ) -> Self {
        let full = effective_doppel_config(global, local, repo);
        let stages = WorkStage::ALL.map(|s| stage_source(global, local, repo, &full, s));
        let stage_of = |s: WorkStage| stages[stage_index(s)].unwrap_or(SetBy::Global);
        let key = |value: Val, own: Option<Val>, theirs: Option<Val>| -> SetBy {
            if own == Some(value) {
                SetBy::Project
            } else if theirs == Some(value) {
                SetBy::Repo
            } else {
                SetBy::Global
            }
        };
        let auto = |pick: fn(&DoppelOverlay) -> Option<Autonomy>, value: Autonomy| {
            key(
                Val::Autonomy(value),
                local.and_then(pick).map(Val::Autonomy),
                repo.and_then(pick).map(Val::Autonomy),
            )
        };
        // What a key would be before a stage caps it: the user's own file
        // over every project's, lowered by the committed one.
        let uncapped = |own: Option<Val>, every: Val, theirs: Option<Val>| -> Val {
            let mine = own.unwrap_or(every);
            theirs.filter(|t| t.rank() < mine.rank()).unwrap_or(mine)
        };
        let observe_raw = uncapped(
            local.and_then(|o| o.observe).map(Val::Autonomy),
            Val::Autonomy(global.observe),
            repo.and_then(|o| o.observe).map(Val::Autonomy),
        );
        let observe = if Val::Autonomy(full.observe).rank() < observe_raw.rank() {
            stage_of(WorkStage::Operate)
        } else {
            auto(|o| o.observe, full.observe)
        };
        let merge_raw = uncapped(
            local.and_then(|o| o.auto_merge_dependabot).map(Val::Merge),
            Val::Merge(global.auto_merge_dependabot),
            repo.and_then(|o| o.auto_merge_dependabot).map(Val::Merge),
        );
        let auto_merge_dependabot =
            if Val::Merge(full.auto_merge_dependabot).rank() < merge_raw.rank() {
                stage_of(WorkStage::Maintain)
            } else {
                key(
                    Val::Merge(full.auto_merge_dependabot),
                    local.and_then(|o| o.auto_merge_dependabot).map(Val::Merge),
                    repo.and_then(|o| o.auto_merge_dependabot).map(Val::Merge),
                )
            };
        let enabled = if global.enabled && local.and_then(|o| o.enabled) == Some(false) {
            SetBy::Project
        } else if global.enabled && repo.and_then(|o| o.enabled) == Some(false) {
            SetBy::Repo
        } else {
            SetBy::Global
        };
        let paused = if local.and_then(|o| o.paused) == Some(true) {
            Some(SetBy::Project)
        } else if repo.and_then(|o| o.paused) == Some(true) {
            Some(SetBy::Repo)
        } else {
            None
        };
        Self {
            enabled,
            paused,
            research: auto(|o| o.research, full.research),
            research_web: key(
                Val::Bool(full.research_web),
                local.and_then(|o| o.research_web).map(Val::Bool),
                repo.and_then(|o| o.research_web).map(Val::Bool),
            ),
            fix: auto(|o| o.fix, full.fix),
            observe,
            auto_merge_dependabot,
            stages,
        }
    }

    /// Where `stage`'s level in force comes from; `None` when none is.
    #[must_use]
    pub fn stage(&self, stage: WorkStage) -> Option<SetBy> {
        self.stages[stage_index(stage)]
    }

    fn stage_or_global(&self, stage: WorkStage) -> SetBy {
        self.stage(stage).unwrap_or(SetBy::Global)
    }
}

/// Where `stage`'s level in `full` (the resolved settings) comes from.
fn stage_source(
    global: &DoppelConfig,
    local: Option<&DoppelOverlay>,
    repo: Option<&DoppelOverlay>,
    full: &DoppelConfig,
    stage: WorkStage,
) -> Option<SetBy> {
    let level = full.lifecycle?.level(stage);
    let set_in = |o: Option<&DoppelOverlay>| o.and_then(|o| o.lifecycle?.level(stage));
    Some(if set_in(local) == Some(level) {
        SetBy::Project
    } else if set_in(repo) == Some(level) {
        SetBy::Repo
    } else if global.lifecycle.is_some_and(|l| l.level(stage) == level) {
        SetBy::Global
    } else {
        SetBy::Legacy
    })
}

/// What doppel reads now besides the settings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Live {
    /// A settings file that could decide this does not read, and which.
    /// An absent optional file is fine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreadable: Option<SetBy>,
    /// The project is not (or no longer) known.
    pub unknown_project: bool,
    /// The project's switch in Settings → doppel is off.
    pub ledger_paused: bool,
    /// Some installed agent can run a fix that cannot push.
    pub isolated_worker: bool,
    /// The day's dollar budget is spent.
    pub budget_spent: bool,
    /// The plan is nearly used up.
    pub backing_off: bool,
}

/// Who pushed a fix whose merge is decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushBy {
    /// raum pushed it without asking, in a stage set to Handle it or more.
    Automatic,
    /// raum pushed it on the owner's Allow.
    Owner,
    /// Not recorded (an older push, or none).
    Unknown,
}

/// Where a check or log target stands with the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    Approved,
    /// Proposed, never allowed.
    Proposed,
    Denied,
    /// Allowed once, stopped by a rule (it reads log lines).
    Paused,
    /// Not there any more.
    Missing,
}

impl Approval {
    #[must_use]
    pub fn of_probe(probe: Option<&Probe>) -> Self {
        match probe {
            None => Self::Missing,
            Some(p) if p.paused.is_some() && p.status != ProbeStatus::Denied => Self::Paused,
            Some(p) => Self::of_status(p.status),
        }
    }

    #[must_use]
    pub fn of_target(target: Option<&LogTarget>) -> Self {
        target.map_or(Self::Missing, |t| Self::of_status(t.status))
    }

    fn of_status(status: ProbeStatus) -> Self {
        match status {
            ProbeStatus::Allowed => Self::Approved,
            ProbeStatus::Proposed => Self::Proposed,
            ProbeStatus::Denied => Self::Denied,
        }
    }
}

/// What an action is about. The default is a forecast: no item, no stage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Subject {
    /// Every stage that constrains it: the stage of the work it is in, and
    /// the stage a goal or parent it serves started in. The most
    /// restrictive wins.
    pub stages: Vec<WorkStage>,
    /// It came from text written outside the project.
    pub outside: bool,
    /// Its investigation could read web pages.
    pub web_informed: bool,
    /// The owner said no to this fix or action before.
    pub declined: bool,
    /// The owner said not now to fixing it.
    pub not_now: bool,
    /// The owner took it over.
    pub taken_over: bool,
    /// It changes something that always asks.
    pub asks_first: bool,
    /// Who pushed the fix a merge is about.
    pub push: Option<PushBy>,
    /// Where the check or log target stands; `None` for a forecast.
    pub approval: Option<Approval>,
    /// The watch behind it is switched off, and by whom.
    pub muted: Option<SetBy>,
    /// Today's limit for this kind of action is reached.
    pub daily_cap: bool,
    /// Something fails on the default branch or in a deploy.
    pub branch_red: bool,
}

impl Subject {
    /// Work in `stage`, nothing else known.
    #[must_use]
    pub fn stage(stage: WorkStage) -> Self {
        Self {
            stages: vec![stage],
            ..Self::default()
        }
    }

    /// Work in every stage of `stages`.
    #[must_use]
    pub fn stages(stages: impl IntoIterator<Item = WorkStage>) -> Self {
        let mut all: Vec<WorkStage> = Vec::new();
        for stage in stages {
            if !all.contains(&stage) {
                all.push(stage);
            }
        }
        Self {
            stages: all,
            ..Self::default()
        }
    }
}

/// Everything one decision reads.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    /// The settings in force for the project (`resolve_doppel_config`).
    pub cfg: &'a DoppelConfig,
    pub sources: &'a Sources,
    pub live: Live,
}

// ---- the decision ---------------------------------------------------------------

/// What doppel may do about `action` for `subject` now, and why.
#[must_use]
pub fn decide(action: Action, subject: &Subject, ctx: &Context<'_>) -> Decision {
    let mut decision = decide_once(action, subject, ctx);
    if !ctx.live.isolated_worker
        && decision
            .reasons
            .iter()
            .any(|r| r.code == Code::NoIsolatedWorker)
    {
        let with = Context {
            live: Live {
                isolated_worker: true,
                ..ctx.live
            },
            ..*ctx
        };
        let would = decide_once(action, subject, &with).verdict;
        if would > decision.verdict {
            decision.with_worker = Some(would);
        }
    }
    decision
}

/// Reasons as they are found, and the lowest verdict they allow.
struct Acc {
    action: Action,
    reasons: Vec<Reason>,
    floor: Verdict,
}

impl Acc {
    fn new(action: Action) -> Self {
        Self {
            action,
            reasons: Vec::new(),
            floor: Verdict::Automatic,
        }
    }

    fn add(&mut self, code: Code, by: SetBy, stage: Option<WorkStage>, caps: Verdict) {
        let reason = Reason {
            code,
            by,
            stage,
            caps,
        };
        if !self.reasons.contains(&reason) {
            self.reasons.push(reason);
        }
        self.floor = self.floor.min(caps);
    }

    /// The setting methods are the truth for a stage: never let more
    /// through than they do, and say so when no reason did.
    fn hold_to(&mut self, stage: Option<WorkStage>, most: Verdict) {
        if self.floor > most {
            self.add(Code::Withheld, SetBy::Global, stage, most);
        }
    }

    fn finish(mut self) -> Decision {
        // Most restrictive first; otherwise as found.
        self.reasons.sort_by_key(|r| r.caps);
        Decision {
            action: self.action,
            verdict: self.floor,
            reasons: self.reasons,
            with_worker: None,
        }
    }
}

fn decide_once(action: Action, subject: &Subject, ctx: &Context<'_>) -> Decision {
    let mut acc = Acc::new(action);
    gates(&mut acc, ctx);
    match action {
        Action::Investigate | Action::WebResearch => {
            each_stage(&mut acc, subject, |acc, s| investigate(acc, s, ctx));
            from_item(&mut acc, subject);
            spends(&mut acc, subject, ctx);
            if action == Action::WebResearch && !ctx.cfg.research_web && acc.floor.on_its_own() {
                acc.add(
                    Code::WebOff,
                    ctx.sources.research_web,
                    None,
                    Verdict::Unavailable,
                );
            }
        }
        Action::Fix => {
            each_stage(&mut acc, subject, |acc, s| code_work(acc, s, ctx));
            worker(&mut acc, ctx, Verdict::Owner);
            from_item(&mut acc, subject);
            spends(&mut acc, subject, ctx);
        }
        Action::Push => {
            each_stage(&mut acc, subject, |acc, s| code_work(acc, s, ctx));
            worker(&mut acc, ctx, Verdict::Unavailable);
            from_item(&mut acc, subject);
        }
        Action::MergeFix => {
            each_stage(&mut acc, subject, |acc, s| code_work(acc, s, ctx));
            worker(&mut acc, ctx, Verdict::Unavailable);
            from_item(&mut acc, subject);
            match subject.push {
                Some(PushBy::Owner) => {
                    acc.add(Code::PushedOnApproval, SetBy::Item, None, Verdict::Owner);
                }
                Some(PushBy::Unknown) => {
                    acc.add(Code::PushUnknown, SetBy::Item, None, Verdict::Owner);
                }
                Some(PushBy::Automatic) | None => {}
            }
            holds(&mut acc, subject);
        }
        Action::MergeUpdates => {
            merge_updates(&mut acc, ctx);
            if let Some(by) = subject.muted {
                acc.add(Code::WatchMuted, by, None, Verdict::Unavailable);
            }
            holds(&mut acc, subject);
        }
        Action::Probe | Action::ReadLogs => observe(&mut acc, subject, ctx),
    }
    acc.finish()
}

/// What holds every action in the project: doppel or the project off, a
/// project that is gone, a file that does not read, a pause.
fn gates(acc: &mut Acc, ctx: &Context<'_>) {
    let (cfg, src, live) = (ctx.cfg, ctx.sources, ctx.live);
    if live.unknown_project {
        acc.add(
            Code::UnknownProject,
            SetBy::Live,
            None,
            Verdict::Unavailable,
        );
    }
    if !cfg.enabled {
        let code = if src.enabled == SetBy::Global {
            Code::DoppelOff
        } else {
            Code::ProjectOff
        };
        acc.add(code, src.enabled, None, Verdict::Unavailable);
    }
    if let Some(file) = live.unreadable {
        acc.add(Code::Unreadable, file, None, Verdict::Deferred);
    }
    if cfg.paused {
        acc.add(
            Code::Paused,
            src.paused.unwrap_or(SetBy::Project),
            None,
            Verdict::Deferred,
        );
    }
    if live.ledger_paused {
        acc.add(Code::Paused, SetBy::Ledger, None, Verdict::Deferred);
    }
}

fn each_stage(acc: &mut Acc, subject: &Subject, mut per: impl FnMut(&mut Acc, WorkStage)) {
    if subject.stages.is_empty() {
        acc.add(Code::NoStage, SetBy::Rule, None, Verdict::Owner);
    }
    for stage in &subject.stages {
        per(acc, *stage);
    }
}

fn investigate(acc: &mut Acc, stage: WorkStage, ctx: &Context<'_>) {
    let (cfg, src) = (ctx.cfg, ctx.sources);
    match cfg.research {
        Autonomy::Off => acc.add(Code::ResearchOff, src.research, None, Verdict::Unavailable),
        Autonomy::Ask => acc.add(Code::ResearchAsk, src.research, None, Verdict::Owner),
        Autonomy::Auto => {}
    }
    if cfg.level(stage) == Some(Level::Tell) {
        acc.add(
            Code::StageTell,
            src.stage_or_global(stage),
            Some(stage),
            Verdict::Owner,
        );
    }
    acc.hold_to(Some(stage), Verdict::of(cfg.research_for(stage)));
}

/// All code actions require the fix grant. Explain the stage ceiling
/// separately, retaining the config decision as the upper bound.
fn code_work(acc: &mut Acc, stage: WorkStage, ctx: &Context<'_>) {
    let (cfg, src) = (ctx.cfg, ctx.sources);
    let merge = acc.action == Action::MergeFix;
    if merge && !stage.can_be_merged() {
        acc.add(
            Code::StageNeverMerges,
            SetBy::Rule,
            Some(stage),
            Verdict::Unavailable,
        );
        return;
    }
    match cfg.fix {
        Autonomy::Off => acc.add(Code::FixOff, src.fix, None, Verdict::Unavailable),
        Autonomy::Ask => acc.add(Code::FixAsk, src.fix, None, Verdict::Owner),
        Autonomy::Auto => {}
    }
    let fix = acc.action == Action::Fix;
    let reason = match cfg.level(stage) {
        None if !fix => Some((Code::NoStages, SetBy::Global)),
        Some(_) if !stage.can_be_handled() => Some((Code::StagePreparesOnly, SetBy::Rule)),
        Some(Level::Tell) if fix => Some((Code::StageTell, src.stage_or_global(stage))),
        Some(level) if merge && level < Level::Merge => {
            Some((Code::StageBelowMerge, src.stage_or_global(stage)))
        }
        Some(level) if acc.action == Action::Push && level < Level::Handle => {
            Some((Code::StageBelowHandle, src.stage_or_global(stage)))
        }
        _ => None,
    };
    if let Some((code, by)) = reason {
        acc.add(code, by, Some(stage), Verdict::Owner);
    }
    let mut cap = Verdict::of(cfg.fix_for(stage));
    if (merge && !cfg.merges_for(stage)) || (acc.action == Action::Push && !cfg.pushes_for(stage)) {
        cap = cap.min(Verdict::Owner);
    }
    acc.hold_to(Some(stage), cap);
}

fn merge_updates(acc: &mut Acc, ctx: &Context<'_>) {
    let (cfg, src) = (ctx.cfg, ctx.sources);
    let stage = WorkStage::Maintain;
    let level = cfg.level(stage);
    match level {
        Some(level) if level != Level::Merge => acc.add(
            Code::StageBelowMerge,
            src.stage_or_global(stage),
            Some(stage),
            Verdict::Owner,
        ),
        _ if cfg.auto_merge_dependabot == DependabotMerge::Off => acc.add(
            Code::UpdateRangeOff,
            src.auto_merge_dependabot,
            None,
            Verdict::Owner,
        ),
        _ => {}
    }
    // Before the setup the merge range decides alone, as the heartbeat does.
    let most = if cfg.auto_merge_dependabot != DependabotMerge::Off
        && level.is_none_or(|l| l == Level::Merge)
    {
        Verdict::Automatic
    } else {
        Verdict::Owner
    };
    acc.hold_to(Some(stage), most);
}

fn observe(acc: &mut Acc, subject: &Subject, ctx: &Context<'_>) {
    if ctx.cfg.observe == Autonomy::Off {
        acc.add(
            Code::ObserveOff,
            ctx.sources.observe,
            None,
            Verdict::Unavailable,
        );
    }
    if let Some(by) = subject.muted {
        acc.add(Code::WatchMuted, by, None, Verdict::Unavailable);
    }
    match subject.approval {
        None | Some(Approval::Approved) => {}
        Some(Approval::Proposed) => {
            acc.add(Code::CheckUnapproved, SetBy::Ledger, None, Verdict::Owner);
        }
        Some(Approval::Denied) => {
            acc.add(Code::CheckDenied, SetBy::Ledger, None, Verdict::Unavailable);
        }
        Some(Approval::Paused) => {
            acc.add(Code::CheckPaused, SetBy::Rule, None, Verdict::Unavailable);
        }
        Some(Approval::Missing) => {
            acc.add(
                Code::CheckMissing,
                SetBy::Ledger,
                None,
                Verdict::Unavailable,
            );
        }
    }
}

/// An agent that can be kept from pushing: without one a fix doppel starts
/// waits for a click (it runs as the owner's own session), and raum pushes
/// and merges nothing.
fn worker(acc: &mut Acc, ctx: &Context<'_>, caps: Verdict) {
    if !ctx.live.isolated_worker {
        acc.add(Code::NoIsolatedWorker, SetBy::Live, None, caps);
    }
}

/// What the item itself holds: where it came from, what the owner said.
fn from_item(acc: &mut Acc, subject: &Subject) {
    let code_work = matches!(acc.action, Action::Fix | Action::Push | Action::MergeFix);
    if subject.outside {
        acc.add(Code::OutsideText, SetBy::Item, None, Verdict::Owner);
    }
    if subject.web_informed && code_work {
        acc.add(Code::WebInformed, SetBy::Item, None, Verdict::Owner);
    }
    if subject.declined {
        acc.add(Code::Declined, SetBy::Item, None, Verdict::Owner);
    }
    if subject.not_now && acc.action == Action::Fix {
        acc.add(Code::NotNow, SetBy::Item, None, Verdict::Owner);
    }
    if subject.taken_over {
        acc.add(Code::TakenOver, SetBy::Item, None, Verdict::Unavailable);
    }
    if subject.asks_first && matches!(acc.action, Action::Push | Action::MergeFix) {
        acc.add(Code::AsksFirst, SetBy::Rule, None, Verdict::Owner);
    }
}

/// What spends: the budget and the plan hold it for now.
fn spends(acc: &mut Acc, subject: &Subject, ctx: &Context<'_>) {
    if ctx.live.budget_spent {
        acc.add(Code::BudgetSpent, SetBy::Live, None, Verdict::Deferred);
    }
    if ctx.live.backing_off {
        acc.add(Code::PlanNearlyUsed, SetBy::Live, None, Verdict::Deferred);
    }
    if subject.daily_cap {
        acc.add(Code::DailyCap, SetBy::Live, None, Verdict::Deferred);
    }
}

/// What holds a merge for now: today's count, something red.
fn holds(acc: &mut Acc, subject: &Subject) {
    if subject.daily_cap {
        acc.add(Code::DailyCap, SetBy::Live, None, Verdict::Deferred);
    }
    if subject.branch_red {
        acc.add(Code::BranchRed, SetBy::Live, None, Verdict::Deferred);
    }
}

// ---- the effective view ----------------------------------------------------------

/// One setting in force and where it comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Setting<T> {
    pub value: T,
    pub set_by: SetBy,
}

/// The independent grants in force for a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Grants {
    pub research: Setting<Autonomy>,
    pub research_web: Setting<bool>,
    pub fix: Setting<Autonomy>,
    pub observe: Setting<Autonomy>,
    pub auto_merge_dependabot: Setting<DependabotMerge>,
}

/// One stage as it stands for a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageView {
    pub stage: WorkStage,
    /// The level in force, at most what the stage takes; `None` before
    /// the setup set one.
    pub level: Option<Level>,
    pub set_by: Option<SetBy>,
    /// The highest level the stage takes.
    pub most: Level,
    /// [`Action::PER_STAGE`], in order.
    pub decisions: Vec<Decision>,
}

/// What doppel does on its own in one project, stage by stage, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveView {
    pub enabled: bool,
    pub paused: bool,
    /// Some installed agent can run a fix that cannot push.
    pub isolated_worker: bool,
    /// The setup set levels (here or for every project).
    pub set_up: bool,
    pub grants: Grants,
    /// The limits in force, every project's.
    pub budget: Budget,
    pub stages: Vec<StageView>,
    /// [`Action::PER_PROJECT`], in order, for what the owner already allowed.
    pub actions: Vec<Decision>,
}

/// Every stage and action as [`decide`] answers them now.
#[must_use]
pub fn view(ctx: &Context<'_>) -> EffectiveView {
    let (cfg, src) = (ctx.cfg, ctx.sources);
    let stages = WorkStage::ALL
        .into_iter()
        .map(|stage| StageView {
            stage,
            level: cfg.level(stage),
            set_by: src.stage(stage),
            most: stage.most(),
            decisions: Action::PER_STAGE
                .into_iter()
                .map(|a| decide(a, &Subject::stage(stage), ctx))
                .collect(),
        })
        .collect();
    let allowed = Subject {
        approval: Some(Approval::Approved),
        ..Subject::default()
    };
    EffectiveView {
        enabled: cfg.enabled,
        paused: cfg.paused || ctx.live.ledger_paused,
        isolated_worker: ctx.live.isolated_worker,
        set_up: cfg.lifecycle.is_some(),
        grants: Grants {
            research: Setting {
                value: cfg.research,
                set_by: src.research,
            },
            research_web: Setting {
                value: cfg.research_web,
                set_by: src.research_web,
            },
            fix: Setting {
                value: cfg.fix,
                set_by: src.fix,
            },
            observe: Setting {
                value: cfg.observe,
                set_by: src.observe,
            },
            auto_merge_dependabot: Setting {
                value: cfg.auto_merge_dependabot,
                set_by: src.auto_merge_dependabot,
            },
        },
        budget: Budget::of(cfg),
        stages,
        actions: Action::PER_PROJECT
            .into_iter()
            .map(|a| decide(a, &allowed, ctx))
            .collect(),
    }
}

impl EffectiveView {
    /// The decision for `action` in `stage` (a per-stage action), or for
    /// the project (the others).
    #[must_use]
    pub fn decision(&self, stage: Option<WorkStage>, action: Action) -> Option<&Decision> {
        match stage {
            Some(stage) => self
                .stages
                .iter()
                .find(|s| s.stage == stage)?
                .decisions
                .iter()
                .find(|d| d.action == action),
            None => self.actions.iter().find(|d| d.action == action),
        }
    }

    /// What doppel does on its own, one line per stage and one per project
    /// action, for a chat answer to "what do you handle?": generated from
    /// the same decisions execution uses, so the answer cannot claim more.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for stage in &self.stages {
            let level = stage.level.map_or("no level set", Level::as_str);
            let parts: Vec<String> = stage
                .decisions
                .iter()
                .filter(|d| d.action != Action::WebResearch)
                .map(|d| format!("{} {}", d.action.what(), phrase(d)))
                .collect();
            lines.push(format!(
                "{} ({}, {level}): {}",
                stage.stage.work(),
                stage.stage.as_str(),
                parts.join("; ")
            ));
        }
        for d in &self.actions {
            lines.push(format!("{}: {}", d.action.what(), phrase(d)));
        }
        lines
    }
}

/// How a decision reads in a sentence.
fn phrase(d: &Decision) -> String {
    let why = || d.refusal().unwrap_or_default();
    let worker = match d.with_worker {
        Some(v) if v.on_its_own() => ", on its own once such an agent is installed",
        _ => "",
    };
    match d.verdict {
        Verdict::Automatic => "on its own".to_string(),
        Verdict::Deferred => format!("on its own, not now: {}", why()),
        Verdict::Owner => format!("only after your click: {}{worker}", why()),
        Verdict::Unavailable => format!("not at all: {}{worker}", why()),
    }
}

// ---- reviewed edits ----------------------------------------------------------

/// Where one save goes: every project's settings, or one project's own
/// exceptions. Never both.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Scope {
    Global,
    Project { slug: String },
}

/// A starting point of the setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    /// Watch, triage and report: every stage Tell me.
    TellMe,
    /// Investigate and prepare isolated fixes; pushing waits for an Allow.
    GetItReady,
    /// Also push eligible fixes and open their pull requests.
    HandleIt,
}

/// The same starting point for the wizard and the final permission review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PresetPlan {
    pub levels: Lifecycle,
    pub raises: Vec<Field>,
    pub kept: Vec<Field>,
}

impl Preset {
    /// The levels it sets. No preset merges anything.
    #[must_use]
    pub fn levels(self) -> Lifecycle {
        let (work, handled) = match self {
            Self::TellMe => (Level::Tell, Level::Tell),
            Self::GetItReady => (Level::Prepare, Level::Prepare),
            Self::HandleIt => (Level::Prepare, Level::Handle),
        };
        Lifecycle {
            plan: work,
            build: handled,
            review: work,
            test: handled,
            release: handled,
            deploy: Level::Tell,
            operate: handled,
            maintain: handled,
        }
    }

    /// Only a first global setup can raise an untouched Ask. Off is a revocation.
    #[must_use]
    pub fn plan(self, cfg: &DoppelConfig, first: bool) -> PresetPlan {
        let mut plan = PresetPlan {
            levels: self.levels(),
            raises: vec![],
            kept: vec![],
        };
        if self != Self::TellMe {
            for (field, grant) in [(Field::Research, cfg.research), (Field::Fix, cfg.fix)] {
                match grant {
                    Autonomy::Ask if first => plan.raises.push(field),
                    Autonomy::Auto => {}
                    _ => plan.kept.push(field),
                }
            }
        }
        plan
    }
}

/// What a draft wants of one setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice<T> {
    Set(T),
    /// Follow every project's setting again (a project's own only).
    Inherit,
}

impl<T> Choice<T> {
    fn map<U>(self, f: impl FnOnce(T) -> U) -> Choice<U> {
        match self {
            Self::Set(v) => Choice::Set(f(v)),
            Self::Inherit => Choice::Inherit,
        }
    }
}

/// One stage a draft sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageChoice {
    pub stage: WorkStage,
    pub to: Choice<Level>,
}

/// The grants a draft changes on purpose. Absent: left as they are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GrantDraft {
    pub research: Option<Choice<Autonomy>>,
    pub research_web: Option<Choice<bool>>,
    pub fix: Option<Choice<Autonomy>>,
    pub observe: Option<Choice<Autonomy>>,
    pub auto_merge_dependabot: Option<Choice<DependabotMerge>>,
}

impl GrantDraft {
    fn entries(self) -> Vec<(Field, Choice<Val>)> {
        let mut out = Vec::new();
        if let Some(c) = self.research {
            out.push((Field::Research, c.map(Val::Autonomy)));
        }
        if let Some(c) = self.research_web {
            out.push((Field::ResearchWeb, c.map(Val::Bool)));
        }
        if let Some(c) = self.fix {
            out.push((Field::Fix, c.map(Val::Autonomy)));
        }
        if let Some(c) = self.observe {
            out.push((Field::Observe, c.map(Val::Autonomy)));
        }
        if let Some(c) = self.auto_merge_dependabot {
            out.push((Field::AutoMergeDependabot, c.map(Val::Merge)));
        }
        out
    }
}

/// What the owner is reviewing: a preset, stages and grants for one scope.
/// Applied in that order; what it does not name stays as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupDraft {
    pub scope: Scope,
    #[serde(default)]
    pub preset: Option<Preset>,
    #[serde(default)]
    pub stages: Vec<StageChoice>,
    #[serde(default)]
    pub grants: GrantDraft,
    /// doppel's global switch: a first enable stays a draft until the
    /// owner confirms the review. Every project only.
    #[serde(default)]
    pub enable: Option<bool>,
    /// The plan threshold to save ([`BudgetField::PlanCeilingPercent`]):
    /// a whole percent in `0..=100`, `0` for none. Every project only;
    /// absent or `null` leaves it as it is. Kept as the number that was
    /// sent so a negative, fractional or too large one is refused as
    /// [`SetupError::OutOfBounds`] rather than as an unreadable request.
    #[serde(default)]
    pub plan_ceiling_percent: Option<serde_json::Number>,
    /// The rolling 24-hour spending limit to save
    /// ([`BudgetField::DailyBudgetCents`]): whole US cents in
    /// `0..=u32::MAX`, `0` for no limit. Every project only; absent or
    /// `null` leaves it as it is.
    #[serde(default)]
    pub daily_budget_cents: Option<serde_json::Number>,
}

// ---- the budget ------------------------------------------------------------------

/// What doppel's own work may spend, every project's at once
/// (`plan_ceiling_percent` and `daily_budget_cents` in the global
/// `[doppel]`). The same shape as the setup's `DoppelSetupBudget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    /// Above this share of the plan window doppel's own background work
    /// waits. `0`: no threshold.
    pub plan_ceiling_percent: u32,
    /// The rolling 24-hour spending limit across every project, in US
    /// cents. `0`: no limit.
    pub daily_budget_cents: u32,
}

impl Budget {
    /// The limits `cfg` holds.
    #[must_use]
    pub fn of(cfg: &DoppelConfig) -> Self {
        Self {
            plan_ceiling_percent: cfg.plan_ceiling_percent,
            daily_budget_cents: cfg.daily_budget_cents,
        }
    }
}

/// One limit of the budget, named as the setup's `DoppelSetupBudget` keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BudgetField {
    PlanCeilingPercent,
    DailyBudgetCents,
}

impl BudgetField {
    /// In the order a review lists them.
    pub const ALL: [Self; 2] = [Self::PlanCeilingPercent, Self::DailyBudgetCents];

    /// The least it takes: `0`, which is no limit.
    pub const MIN: u32 = 0;

    /// The most it takes: a percent, or what `config.toml` holds.
    #[must_use]
    pub fn max(self) -> u32 {
        match self {
            Self::PlanCeilingPercent => 100,
            Self::DailyBudgetCents => u32::MAX,
        }
    }

    /// What it is, in words.
    #[must_use]
    pub fn what(self) -> &'static str {
        match self {
            Self::PlanCeilingPercent => "The plan threshold, in percent,",
            Self::DailyBudgetCents => "The daily spending limit, in cents,",
        }
    }

    fn of(self, cfg: &DoppelConfig) -> u32 {
        match self {
            Self::PlanCeilingPercent => cfg.plan_ceiling_percent,
            Self::DailyBudgetCents => cfg.daily_budget_cents,
        }
    }

    fn set(self, cfg: &mut DoppelConfig, to: u32) {
        match self {
            Self::PlanCeilingPercent => cfg.plan_ceiling_percent = to,
            Self::DailyBudgetCents => cfg.daily_budget_cents = to,
        }
    }

    fn drafted(self, draft: &SetupDraft) -> Option<&serde_json::Number> {
        match self {
            Self::PlanCeilingPercent => draft.plan_ceiling_percent.as_ref(),
            Self::DailyBudgetCents => draft.daily_budget_cents.as_ref(),
        }
    }
}

/// One limit a save changes, as the setup's `DoppelBudgetChange`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetChange {
    pub field: BudgetField,
    pub from: u32,
    pub to: u32,
    /// `raise`: doppel may spend more. `0` is no limit, the most.
    pub direction: Direction,
}

/// Whether going from limit `from` to `to` lets doppel spend more: `0` is
/// no limit, above every other.
fn limit_direction(from: u32, to: u32) -> Direction {
    let rank = |v: u32| if v == 0 { u64::MAX } else { u64::from(v) };
    match rank(to).cmp(&rank(from)) {
        std::cmp::Ordering::Greater => Direction::Raise,
        std::cmp::Ordering::Less => Direction::Lower,
        std::cmp::Ordering::Equal => Direction::Same,
    }
}

/// The limits `draft` sets that differ from `global`'s, each checked: only
/// for every project's settings, and a whole number within its bounds.
fn budget_changes(
    draft: &SetupDraft,
    global: &DoppelConfig,
) -> Result<Vec<BudgetChange>, SetupError> {
    let drafted: Vec<(BudgetField, &serde_json::Number)> = BudgetField::ALL
        .into_iter()
        .filter_map(|field| Some((field, field.drafted(draft)?)))
        .collect();
    if drafted.is_empty() {
        return Ok(Vec::new());
    }
    if draft.scope != Scope::Global {
        return Err(SetupError::BudgetIsGlobal);
    }
    let mut out = Vec::new();
    for (field, number) in drafted {
        let to = number
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n <= field.max())
            .ok_or(SetupError::OutOfBounds {
                field,
                min: BudgetField::MIN,
                max: field.max(),
            })?;
        let from = field.of(global);
        if from != to {
            out.push(BudgetChange {
                field,
                from,
                to,
                direction: limit_direction(from, to),
            });
        }
    }
    Ok(out)
}

/// The global `[doppel]` with the budget `changes` written; nothing else.
pub fn apply_budget(cfg: &mut DoppelConfig, changes: &[BudgetChange]) {
    for change in changes {
        change.field.set(cfg, change.to);
    }
}

/// One setting a save can change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Field {
    Enabled,
    Stage { stage: WorkStage },
    Research,
    ResearchWeb,
    Fix,
    Observe,
    AutoMergeDependabot,
}

impl Field {
    fn grants() -> [Self; 5] {
        [
            Self::Research,
            Self::ResearchWeb,
            Self::Fix,
            Self::Observe,
            Self::AutoMergeDependabot,
        ]
    }

    fn key(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Stage { stage } => stage.as_str(),
            Self::Research => "research",
            Self::ResearchWeb => "research_web",
            Self::Fix => "fix",
            Self::Observe => "observe",
            Self::AutoMergeDependabot => "auto_merge_dependabot",
        }
    }
}

/// A setting's value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Val {
    Bool(bool),
    Level(Level),
    Autonomy(Autonomy),
    Merge(DependabotMerge),
}

impl Val {
    /// How much it lets doppel do, within its kind.
    fn rank(self) -> u8 {
        match self {
            Self::Bool(b) => u8::from(b),
            Self::Level(l) => l as u8,
            Self::Autonomy(a) => a as u8,
            Self::Merge(m) => m as u8,
        }
    }

    fn toml(self) -> toml_edit::Item {
        match self {
            Self::Bool(b) => toml_edit::value(b),
            Self::Level(l) => toml_edit::value(l.as_str()),
            Self::Autonomy(a) => toml_edit::value(autonomy_str(a)),
            Self::Merge(m) => toml_edit::value(merge_str(m)),
        }
    }
}

fn autonomy_str(a: Autonomy) -> &'static str {
    match a {
        Autonomy::Off => "off",
        Autonomy::Ask => "ask",
        Autonomy::Auto => "auto",
    }
}

fn merge_str(m: DependabotMerge) -> &'static str {
    match m {
        DependabotMerge::Off => "off",
        DependabotMerge::Patch => "patch",
        DependabotMerge::Minor => "minor",
    }
}

/// One setting before or after a save.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Slot {
    /// What the saved scope's own file says; `None`: a project follows
    /// every project's setting (or no setup set a level).
    pub own: Option<Val>,
    /// What is in force there.
    pub effective: Option<Val>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Raise,
    Lower,
    /// What is in force stays; where it is set changes.
    Same,
}

/// One field of the reviewed diff, with what it was and will be, its
/// inheritance included: what conflict-aware replay and Undo need.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldChange {
    pub field: Field,
    pub before: Slot,
    pub after: Slot,
    pub direction: Direction,
}

/// One action whose answer the save changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<WorkStage>,
    pub action: Action,
    pub before: Verdict,
    pub after: Verdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub with_worker: Option<Verdict>,
    /// Why it stands as it does after the save.
    pub reasons: Vec<Reason>,
}

/// What a save means for one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEffect {
    pub slug: String,
    pub name: String,
    /// Everything as it would stand after the save.
    pub view: EffectiveView,
    /// Every decision that changes.
    pub changed: Vec<ActionChange>,
    /// Where it would newly push or merge on its own (now, or once an agent
    /// that cannot push is installed): what the owner must see before a
    /// grant is restored.
    pub widened: Vec<ActionChange>,
}

/// The review of a draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupPreview {
    pub scope: Scope,
    /// Covers every input of this review and its diff; apply refuses
    /// another.
    pub revision: String,
    pub changes: Vec<FieldChange>,
    /// The limits the save changes, every project's; only for every
    /// project's settings. Plan threshold first.
    pub budget: Vec<BudgetChange>,
    /// Nothing would change (neither `changes` nor `budget`): saving is a
    /// no-op.
    pub unchanged: bool,
    /// Grants the preset assumes but which stay as they are (a revocation,
    /// or a setup that already ran): restoring one is its own choice.
    pub kept: Vec<Field>,
    pub projects: Vec<ProjectEffect>,
}

/// What a save did; the record replay and Undo work from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupReceipt {
    pub scope: Scope,
    pub changes: Vec<FieldChange>,
    pub budget: Vec<BudgetChange>,
    /// Nothing was written.
    pub unchanged: bool,
}

/// Why a review or a save could not go ahead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SetupError {
    UnknownProject,
    /// A settings file this scope reads does not parse.
    Unreadable {
        file: SetBy,
    },
    /// Switching doppel on is for every project.
    EnableIsGlobal,
    /// Following every project's setting is for a project's own exceptions.
    InheritIsProjectOnly,
    /// A first setup names every stage (a preset does).
    IncompleteSetup,
    /// The budget is every project's: a project's own exceptions do not
    /// set it.
    BudgetIsGlobal,
    /// A limit that is not a whole number in `min..=max`.
    OutOfBounds {
        field: BudgetField,
        min: u32,
        max: u32,
    },
    /// Something changed since the review: review again.
    Stale,
    /// The save failed; nothing or part of it may be written.
    NotSaved {
        message: String,
    },
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownProject => f.write_str("That project is gone."),
            Self::Unreadable { file } => {
                write!(
                    f,
                    "{} could not be read, so nothing was changed.",
                    file.text()
                )
            }
            Self::EnableIsGlobal => f.write_str("doppel is switched on for every project."),
            Self::InheritIsProjectOnly => {
                f.write_str("Only a project's own setting can follow every project's.")
            }
            Self::IncompleteSetup => f.write_str("A first setup sets every stage."),
            Self::BudgetIsGlobal => {
                f.write_str("The budget is shared by every project: set it for every project.")
            }
            Self::OutOfBounds { field, min, max } => write!(
                f,
                "{} takes a whole number from {min} to {max}.",
                field.what()
            ),
            Self::Stale => f.write_str("The settings changed since this review. Review it again."),
            Self::NotSaved { message } => write!(f, "doppel could not save that: {message}"),
        }
    }
}

impl std::error::Error for SetupError {}

/// One project as the review reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInput {
    pub slug: String,
    pub name: String,
    /// `[doppel]` of its `project.toml`.
    pub local: Option<DoppelOverlay>,
    /// `[doppel]` of its committed `.raum.toml`.
    pub repo: Option<DoppelOverlay>,
    pub live: Live,
}

impl ProjectInput {
    fn resolved(&self, global: &DoppelConfig) -> (DoppelConfig, Sources) {
        resolve(global, self.local.as_ref(), self.repo.as_ref())
    }
}

/// Everything a review reads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupInputs {
    pub global: DoppelConfig,
    pub projects: Vec<ProjectInput>,
}

/// The settings in force and where each comes from.
#[must_use]
pub fn resolve(
    global: &DoppelConfig,
    local: Option<&DoppelOverlay>,
    repo: Option<&DoppelOverlay>,
) -> (DoppelConfig, Sources) {
    (
        effective_doppel_config(global, local, repo),
        Sources::of(global, local, repo),
    )
}

/// What `field` says in the global `[doppel]`.
#[must_use]
pub fn own_global(cfg: &DoppelConfig, field: Field) -> Option<Val> {
    Some(match field {
        Field::Enabled => Val::Bool(cfg.enabled),
        Field::Stage { stage } => Val::Level(cfg.lifecycle?.level(stage)),
        Field::Research => Val::Autonomy(cfg.research),
        Field::ResearchWeb => Val::Bool(cfg.research_web),
        Field::Fix => Val::Autonomy(cfg.fix),
        Field::Observe => Val::Autonomy(cfg.observe),
        Field::AutoMergeDependabot => Val::Merge(cfg.auto_merge_dependabot),
    })
}

/// What `field` says in a project's own `[doppel]`; `None` where it follows
/// every project's.
#[must_use]
pub fn own_project(overlay: Option<&DoppelOverlay>, field: Field) -> Option<Val> {
    let o = overlay?;
    match field {
        Field::Enabled => o.enabled.map(Val::Bool),
        Field::Stage { stage } => o.lifecycle?.level(stage).map(Val::Level),
        Field::Research => o.research.map(Val::Autonomy),
        Field::ResearchWeb => o.research_web.map(Val::Bool),
        Field::Fix => o.fix.map(Val::Autonomy),
        Field::Observe => o.observe.map(Val::Autonomy),
        Field::AutoMergeDependabot => o.auto_merge_dependabot.map(Val::Merge),
    }
}

/// What `field` is in force as, in resolved settings.
#[must_use]
pub fn in_force(cfg: &DoppelConfig, field: Field) -> Option<Val> {
    match field {
        Field::Stage { stage } => cfg.level(stage).map(Val::Level),
        other => own_global(cfg, other),
    }
}

/// Each field a draft sets, and to what (`None`: follow every project's).
type Targets = Vec<(Field, Option<Val>)>;

/// The fields a draft sets and to what, and the grants a preset assumes
/// that stay as they are.
fn targets(draft: &SetupDraft, inputs: &SetupInputs) -> Result<(Targets, Vec<Field>), SetupError> {
    let global = matches!(draft.scope, Scope::Global);
    let project = match &draft.scope {
        Scope::Global => None,
        Scope::Project { slug } => Some(
            inputs
                .projects
                .iter()
                .find(|p| &p.slug == slug)
                .ok_or(SetupError::UnknownProject)?,
        ),
    };
    if let Some(file) = project.and_then(|p| p.live.unreadable) {
        return Err(SetupError::Unreadable { file });
    }
    if project.is_some_and(|p| p.live.unknown_project) {
        return Err(SetupError::UnknownProject);
    }
    if !global && draft.enable.is_some() {
        return Err(SetupError::EnableIsGlobal);
    }
    let any_inherit = draft.stages.iter().any(|s| s.to == Choice::Inherit)
        || draft
            .grants
            .entries()
            .iter()
            .any(|(_, c)| *c == Choice::Inherit);
    if global && any_inherit {
        return Err(SetupError::InheritIsProjectOnly);
    }
    let mut out: Targets = Vec::new();
    let mut set = |field: Field, value: Option<Val>| {
        out.retain(|(f, _)| *f != field);
        out.push((field, value));
    };
    let mut kept = Vec::new();
    if let Some(preset) = draft.preset {
        let plan = match project {
            None => preset.plan(&inputs.global, inputs.global.lifecycle.is_none()),
            Some(p) => preset.plan(&p.resolved(&inputs.global).0, false),
        };
        for stage in WorkStage::ALL {
            set(
                Field::Stage { stage },
                Some(Val::Level(plan.levels.level(stage))),
            );
        }
        for field in plan.raises {
            set(field, Some(Val::Autonomy(Autonomy::Auto)));
        }
        kept = plan.kept;
    }
    for choice in &draft.stages {
        let value = match choice.to {
            Choice::Set(level) => Some(Val::Level(level)),
            Choice::Inherit => None,
        };
        set(
            Field::Stage {
                stage: choice.stage,
            },
            value,
        );
    }
    for (field, choice) in draft.grants.entries() {
        let value = match choice {
            Choice::Set(v) => Some(v),
            Choice::Inherit => None,
        };
        set(field, value);
        kept.retain(|k| *k != field);
    }
    if let Some(on) = draft.enable {
        set(Field::Enabled, Some(Val::Bool(on)));
    }
    if global && inputs.global.lifecycle.is_none() {
        let stages = out
            .iter()
            .filter(|(f, _)| matches!(f, Field::Stage { .. }))
            .count();
        if stages != 0 && stages != WorkStage::ALL.len() {
            return Err(SetupError::IncompleteSetup);
        }
    }
    Ok((out, kept))
}

/// The global `[doppel]` with `changes` written.
pub fn apply_global(cfg: &mut DoppelConfig, changes: &[FieldChange]) {
    // Stages first, from the switches as they were. A first setup names
    // every stage ([`preview`] refuses one that does not), so the older
    // switches never fill one in.
    let mut levels = cfg.lifecycle.unwrap_or_else(|| Lifecycle::of_switches(cfg));
    let mut stages = false;
    for change in changes {
        if let (Field::Stage { stage }, Some(Val::Level(level))) = (change.field, change.after.own)
        {
            levels.set(stage, level);
            stages = true;
        }
    }
    if stages {
        cfg.lifecycle = Some(levels);
    }
    for change in changes {
        match (change.field, change.after.own) {
            (Field::Enabled, Some(Val::Bool(on))) => cfg.enabled = on,
            (Field::Research, Some(Val::Autonomy(a))) => cfg.research = a,
            (Field::ResearchWeb, Some(Val::Bool(on))) => cfg.research_web = on,
            (Field::Fix, Some(Val::Autonomy(a))) => cfg.fix = a,
            (Field::Observe, Some(Val::Autonomy(a))) => cfg.observe = a,
            (Field::AutoMergeDependabot, Some(Val::Merge(m))) => cfg.auto_merge_dependabot = m,
            _ => {}
        }
    }
}

fn set_overlay_stage(lc: &mut LifecycleOverlay, stage: WorkStage, to: Option<Level>) {
    *match stage {
        WorkStage::Plan => &mut lc.plan,
        WorkStage::Build => &mut lc.build,
        WorkStage::Review => &mut lc.review,
        WorkStage::Test => &mut lc.test,
        WorkStage::Release => &mut lc.release,
        WorkStage::Deploy => &mut lc.deploy,
        WorkStage::Operate => &mut lc.operate,
        WorkStage::Maintain => &mut lc.maintain,
    } = to;
}

/// A project's own `[doppel]` with `changes` written: what
/// [`apply_project_toml`] writes into its file.
pub fn apply_overlay(overlay: &mut DoppelOverlay, changes: &[FieldChange]) {
    for change in changes {
        let own = change.after.own;
        match change.field {
            Field::Enabled => overlay.enabled = own.and_then(as_bool),
            Field::Stage { stage } => {
                let mut lc = overlay.lifecycle.unwrap_or_default();
                set_overlay_stage(
                    &mut lc,
                    stage,
                    own.and_then(|v| match v {
                        Val::Level(l) => Some(l),
                        _ => None,
                    }),
                );
                overlay.lifecycle = (lc != LifecycleOverlay::default()).then_some(lc);
            }
            Field::Research => overlay.research = own.and_then(as_autonomy),
            Field::ResearchWeb => overlay.research_web = own.and_then(as_bool),
            Field::Fix => overlay.fix = own.and_then(as_autonomy),
            Field::Observe => overlay.observe = own.and_then(as_autonomy),
            Field::AutoMergeDependabot => {
                overlay.auto_merge_dependabot = own.and_then(|v| match v {
                    Val::Merge(m) => Some(m),
                    _ => None,
                });
            }
        }
    }
}

fn as_bool(v: Val) -> Option<bool> {
    match v {
        Val::Bool(b) => Some(b),
        _ => None,
    }
}

fn as_autonomy(v: Val) -> Option<Autonomy> {
    match v {
        Val::Autonomy(a) => Some(a),
        _ => None,
    }
}

/// The text of a project's `project.toml` with `changes` written into its
/// `[doppel]`, every other key and comment as it was. A key set back to
/// follow every project's is removed. Refuses a file that does not parse
/// rather than rewriting it.
pub fn apply_project_toml(raw: &str, changes: &[FieldChange]) -> Result<String, String> {
    let mut text = raw.to_string();
    for change in changes {
        if let Field::Stage { stage } = change.field {
            let to = match change.after.own {
                Some(Val::Level(level)) => Some(level),
                _ => None,
            };
            text = set_overlay_lifecycle(&text, stage, to)?;
        }
    }
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("project.toml does not parse, so it was left alone: {e}"))?;
    for change in changes {
        if matches!(change.field, Field::Stage { .. }) {
            continue;
        }
        let key = change.field.key();
        match change.after.own {
            Some(value) => {
                doc.entry("doppel")
                    .or_insert(toml_edit::table())
                    .as_table_like_mut()
                    .ok_or("`doppel` in project.toml is not a table")?
                    .insert(key, value.toml());
            }
            None => {
                if let Some(doppel) = doc
                    .get_mut("doppel")
                    .and_then(toml_edit::Item::as_table_like_mut)
                {
                    doppel.remove(key);
                }
            }
        }
    }
    Ok(doc.to_string())
}

/// Review `draft` against `inputs`: the typed diff of its one scope, what it
/// means for each affected project, and the revision a save must present.
pub fn preview(draft: &SetupDraft, inputs: &SetupInputs) -> Result<SetupPreview, SetupError> {
    let (targets, kept) = targets(draft, inputs)?;
    let budget = budget_changes(draft, &inputs.global)?;
    let (changes, affected): (Vec<FieldChange>, Vec<&ProjectInput>) = match &draft.scope {
        Scope::Global => {
            let mut after = inputs.global.clone();
            let mut changes: Vec<FieldChange> = targets
                .iter()
                .filter(|(field, value)| own_global(&inputs.global, *field) != *value)
                .map(|(field, value)| FieldChange {
                    field: *field,
                    before: Slot {
                        own: own_global(&inputs.global, *field),
                        effective: in_force(&inputs.global, *field),
                    },
                    after: Slot {
                        own: *value,
                        effective: None,
                    },
                    direction: Direction::Same,
                })
                .collect();
            apply_global(&mut after, &changes);
            for change in &mut changes {
                change.after.effective = in_force(&after, change.field);
                change.direction = direction(change);
            }
            (changes, inputs.projects.iter().collect())
        }
        Scope::Project { slug } => {
            let project = inputs
                .projects
                .iter()
                .find(|p| &p.slug == slug)
                .ok_or(SetupError::UnknownProject)?;
            let local = project.local.as_ref();
            let (before_cfg, _) = project.resolved(&inputs.global);
            let mut changes: Vec<FieldChange> = targets
                .iter()
                .filter(|(field, value)| own_project(local, *field) != *value)
                .map(|(field, value)| FieldChange {
                    field: *field,
                    before: Slot {
                        own: own_project(local, *field),
                        effective: in_force(&before_cfg, *field),
                    },
                    after: Slot {
                        own: *value,
                        effective: None,
                    },
                    direction: Direction::Same,
                })
                .collect();
            let mut overlay = project.local.clone().unwrap_or_default();
            apply_overlay(&mut overlay, &changes);
            let after_cfg =
                effective_doppel_config(&inputs.global, Some(&overlay), project.repo.as_ref());
            for change in &mut changes {
                change.after.effective = in_force(&after_cfg, change.field);
                change.direction = direction(change);
            }
            (changes, vec![project])
        }
    };
    let mut global_after = inputs.global.clone();
    if draft.scope == Scope::Global {
        apply_global(&mut global_after, &changes);
        apply_budget(&mut global_after, &budget);
    }
    let projects = affected
        .iter()
        .map(|p| {
            let mut local_after = p.local.clone();
            if draft.scope != Scope::Global && !changes.is_empty() {
                let mut overlay = local_after.unwrap_or_default();
                apply_overlay(&mut overlay, &changes);
                local_after = Some(overlay);
            }
            effect_on(p, &inputs.global, &global_after, local_after.as_ref())
        })
        .collect();
    let revision = revision(&draft.scope, &changes, &budget, inputs, &affected);
    Ok(SetupPreview {
        scope: draft.scope.clone(),
        revision,
        unchanged: changes.is_empty() && budget.is_empty(),
        changes,
        budget,
        kept,
        projects,
    })
}

fn direction(change: &FieldChange) -> Direction {
    let rank = |s: &Slot| s.effective.map_or(0, Val::rank);
    match rank(&change.after).cmp(&rank(&change.before)) {
        std::cmp::Ordering::Greater => Direction::Raise,
        std::cmp::Ordering::Less => Direction::Lower,
        std::cmp::Ordering::Equal => Direction::Same,
    }
}

/// What a save means for project `p`.
fn effect_on(
    p: &ProjectInput,
    global_before: &DoppelConfig,
    global_after: &DoppelConfig,
    local_after: Option<&DoppelOverlay>,
) -> ProjectEffect {
    let (cfg_before, src_before) = p.resolved(global_before);
    let (cfg_after, src_after) = resolve(global_after, local_after, p.repo.as_ref());
    let before = view(&Context {
        cfg: &cfg_before,
        sources: &src_before,
        live: p.live,
    });
    let after = view(&Context {
        cfg: &cfg_after,
        sources: &src_after,
        live: p.live,
    });
    let mut changed = Vec::new();
    let mut pairs: Vec<(Option<WorkStage>, &Decision, &Decision)> = Vec::new();
    for (b, a) in before.stages.iter().zip(&after.stages) {
        for (db, da) in b.decisions.iter().zip(&a.decisions) {
            pairs.push((Some(a.stage), db, da));
        }
    }
    for (db, da) in before.actions.iter().zip(&after.actions) {
        pairs.push((None, db, da));
    }
    for (stage, b, a) in pairs {
        if b.verdict != a.verdict || b.with_worker != a.with_worker {
            changed.push(ActionChange {
                stage,
                action: a.action,
                before: b.verdict,
                after: a.verdict,
                with_worker: a.with_worker,
                reasons: a.reasons.clone(),
            });
        }
    }
    let would =
        |v: Verdict, w: Option<Verdict>| v.on_its_own() || w.is_some_and(Verdict::on_its_own);
    let widened = changed
        .iter()
        .filter(|c| {
            matches!(
                c.action,
                Action::Push | Action::MergeFix | Action::MergeUpdates
            )
        })
        .filter(|c| {
            let before = before
                .decision(c.stage, c.action)
                .is_some_and(|d| would(d.verdict, d.with_worker));
            would(c.after, c.with_worker) && !before
        })
        .cloned()
        .collect();
    ProjectEffect {
        slug: p.slug.clone(),
        name: p.name.clone(),
        view: after,
        changed,
        widened,
    }
}

/// A digest of everything the review showed: the scope, its diff and budget
/// diff, the global settings (the budget included) and every affected
/// project as read. Two reviews with the same revision showed the same
/// thing.
fn revision(
    scope: &Scope,
    changes: &[FieldChange],
    budget: &[BudgetChange],
    inputs: &SetupInputs,
    affected: &[&ProjectInput],
) -> String {
    #[derive(Serialize)]
    struct Covered<'a> {
        scope: &'a Scope,
        changes: &'a [FieldChange],
        budget: &'a [BudgetChange],
        global: &'a DoppelConfig,
        projects: &'a [&'a ProjectInput],
    }
    let bytes = serde_json::to_vec(&Covered {
        scope,
        changes,
        budget,
        global: &inputs.global,
        projects: affected,
    })
    .unwrap_or_default();
    Sha256::digest(&bytes)
        .iter()
        .take(16)
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Undo of a save, decided against what each field holds now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Undo {
    /// What goes back: each field still as the save left it, to what it
    /// was, following every project's setting again where it did.
    pub changes: Vec<FieldChange>,
    /// Fields changed since: left as they are now, and named.
    pub conflicts: Vec<Field>,
}

/// Undo `applied` where `own` (what each field of the same scope holds now)
/// still says what the save wrote.
pub fn undo(applied: &[FieldChange], own: impl Fn(Field) -> Option<Val>) -> Undo {
    let mut out = Undo {
        changes: Vec::new(),
        conflicts: Vec::new(),
    };
    for change in applied {
        if own(change.field) == change.after.own {
            let mut back = FieldChange {
                field: change.field,
                before: change.after,
                after: change.before,
                direction: Direction::Same,
            };
            back.direction = direction(&back);
            out.changes.push(back);
        } else {
            out.conflicts.push(change.field);
        }
    }
    out
}

/// The `[doppel]` keys of a settings file that decide what doppel may do
/// and are there but cannot be read (a typo, a wrong type). The lenient
/// read drops such a key, which would let the setting above it take over
/// in silence; a caller treats them as an unreadable file. `Err` when the
/// file does not parse at all. A file without `[doppel]` has none.
pub fn unreadable_keys(raw: &str) -> Result<Vec<String>, String> {
    let table: toml::Table = toml::from_str(raw).map_err(|e| e.to_string())?;
    let Some(doppel) = table.get("doppel") else {
        return Ok(Vec::new());
    };
    let Some(doppel) = doppel.as_table() else {
        return Ok(vec!["doppel".to_string()]);
    };
    let reads = |key: &str, value: &toml::Value| match key {
        "enabled" | "paused" | "research_web" => value.is_bool(),
        "research" | "fix" | "observe" => value.clone().try_into::<Autonomy>().is_ok(),
        "auto_merge_dependabot" => value.clone().try_into::<DependabotMerge>().is_ok(),
        _ => true,
    };
    let mut bad: Vec<String> = [
        "enabled",
        "paused",
        "research",
        "research_web",
        "fix",
        "observe",
        "auto_merge_dependabot",
    ]
    .into_iter()
    .filter(|key| doppel.get(*key).is_some_and(|v| !reads(key, v)))
    .map(str::to_string)
    .collect();
    if let Some(stages) = doppel.get("lifecycle") {
        match stages.as_table() {
            None => bad.push("lifecycle".to_string()),
            Some(stages) => {
                for (key, value) in stages {
                    if value.as_str().and_then(Level::parse).is_none() {
                        bad.push(format!("lifecycle.{key}"));
                    }
                }
            }
        }
    }
    Ok(bad)
}

/// Whether `field` is one of the independent grants.
#[must_use]
pub fn is_grant(field: Field) -> bool {
    Field::grants().contains(&field)
}
