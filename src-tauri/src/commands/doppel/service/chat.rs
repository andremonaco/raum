//! A developer's message to doppel (plan 50, P5.5).
//!
//! The message is stored first (`ingest = pending`). A run with no tools,
//! shown the message and nothing else of the project, lists what it asks
//! doppel to change; code checks each change and commits all of them, the
//! ledger they changed, their receipt and the message's new state in one
//! transaction. Writes to the config files follow, settled one by one. Only
//! when the message asks something, or changed nothing, does a read-only
//! run answer it in words. Each step is keyed on the message's stored
//! state, so a turn a restart cut short continues where it stopped and
//! repeats nothing.
//!
//! No model output grants a permission here: the ingestion can only ask
//! doppel to ask again (`take_back`, which lowers `auto` to `ask` and never
//! raises `off`), and the answering run may only keep `know` and `probe`.
//! Work the developer typed themself (a fix, an investigation, work in
//! every project, their dependency updates) is their click: committed
//! with the turn, then started (`start_committed`); what was pasted or
//! answers outside text asks first. A result they hand doppel ("get raum
//! 0.3.0 ready for release by Friday") is read by code alone
//! (`outcome::read_delegation`), never from the ingestion, and taken on
//! once: on their own typed order, or their click on the proposed terms.

use std::future::Future;
use std::path::{Path, PathBuf};

use raum_core::config::{
    DependabotMerge, Level, LifecycleOverlay, WorkStage, effective_doppel_config,
};
use raum_core::doppel::chat_prompt::{
    CHAT_OPS, INGEST_SYSTEM_PROMPT, IngestInput, build_chat_prompt, build_ingest_prompt,
    chat_schema, chat_system_prompt, ingest_focus, ingest_schema, offered_commitments,
    offered_entries, recorded_lines, today_line, watch_choices,
};
use raum_core::doppel::context::gather_context;
use raum_core::doppel::duty::work;
use raum_core::doppel::effects::{
    ApplyCtx, Choice, EffectView, IngestFacts, ProjectRef, VerdictKind, apply_all,
    effects_from_ingest, looks_pasted, question_text, receipt_lines, writes_config,
};
use raum_core::doppel::knowledge::Probe;
use raum_core::doppel::origin::Origin;
use raum_core::doppel::outcome::{
    self as outcome_rules, Clarify, DelegationInput, DelegationRead, DelegationTerms,
    MessageAuthor, OutcomeSource, absorbs, read_delegation, version_token,
};
use raum_core::doppel::prompt::held_back;
use raum_core::doppel::store::outcome::OutcomeFilter;
use raum_core::doppel::understanding::Understanding;
use raum_core::doppel::{
    DoppelItem, DutyFilter, EscalationMode, IngestState, LogTargetRoute, Rule, Situation,
};
use serde::Deserialize;

use super::{
    ActiveSession, ActivityGuard, ActivityKind, AgentKind, AppHandle, AppHandleState, Arc,
    Autonomy, Capability, ConfigStore, DoppelConfig, DoppelOps, DoppelService, Duration, Effect,
    EffectState, HashSet, HeadlessMode, HeadlessOutput, Instant, Job, JournalEntry, JournalKind,
    Ledger, LedgerLimits, Manager, MessageEffect, MessageScope, Mutex, ObserverContext,
    RUN_TIMEOUT, ReceiptRow, Refusal, ReplyCertainty, RunOutcome, RunRecord, RunSkip, RunUsage,
    Runtime, Serialize, TextsFor, ThreadMessage, ThreadRole, TurnFailed, TurnWrite, TurnWritten,
    active_session, ask_changes, autonomy_label, default_observer_model, effects, emit_changed,
    git_facts, harness_for, headless_spec, instruction_present, new_run_id, now_ms, project_name,
    project_texts, redact_text, resolve_observer_harness, runs_on_its_own, runs_today,
    set_global_rule, short_reason, skip_text, understanding_lines, unrule_target_present, verify,
    warn, watch,
};
use crate::commands::doppel::outcome::{accept_in, reconcile_soon};

/// The most an ingestion run may take.
pub(super) const INGEST_TIMEOUT: Duration = Duration::from_secs(60);
/// What the answering run is told was recorded when the ingestion failed.
const INGEST_FAILED: &str = "nothing; that step failed";
/// Said when the answering run had nothing to say about a message that
/// did change something.
const NO_WORDS: &str = "doppel had no answer to this.";

/// A message a restart cut short is worked on for this long after it was
/// sent; an older one is not.
const RESUME_WITHIN_MS: u64 = 60 * 60 * 1000;
/// Under a message raum closed on before answering, once that is too long
/// ago to answer.
pub(super) const NOT_ANSWERED: &str =
    "I did not get to answer this before raum closed. Ask again if it still matters.";
/// The most messages one page of the chat holds.
pub(super) const PAGE_MAX: usize = 100;
const NOT_STORED: &str = "That is no longer there.";
const ALREADY_ANSWERED: &str = "That was already answered.";
const NOT_OFFERED: &str = "That answer is not offered here.";
const NOT_FAILED: &str = "Only a message doppel could not read can be sent again.";
/// After the one question about a result: nothing is pieced together from
/// several messages.
const RESTATE: &str = "I take it on once one message says all of it.";
/// A result asked for where doppel is no longer on.
const OUTCOME_OFF: &str = "I can't take this on: doppel is not on in this project.";

/// What the developer replied to: one of doppel's rows (`seq`), or a card's
/// bubble (`item_id`). Older callers send the seq alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "TargetWire")]
pub struct ReplyTarget {
    pub seq: Option<u64>,
    pub item_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TargetWire {
    Seq(u64),
    Target {
        #[serde(default)]
        seq: Option<u64>,
        #[serde(default, rename = "itemId", alias = "item_id")]
        item_id: Option<String>,
    },
}

impl From<TargetWire> for ReplyTarget {
    fn from(w: TargetWire) -> Self {
        match w {
            TargetWire::Seq(seq) => Self {
                seq: Some(seq),
                item_id: None,
            },
            TargetWire::Target { seq, item_id } => Self {
                seq,
                item_id: item_id
                    .map(|i| i.trim().to_string())
                    .filter(|i| !i.is_empty()),
            },
        }
    }
}

/// A message the developer sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub scope: MessageScope,
    pub text: String,
    pub reply_to: Option<ReplyTarget>,
}

/// What sending returns at once: the message's seq. What it changed and
/// the answer arrive as change events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SentMessage {
    pub seq: u64,
}

/// A page of the chat older than what is shown: its messages, oldest
/// first, and the effects they show.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPage {
    pub messages: Vec<ThreadMessage>,
    pub effects: Vec<EffectView>,
    /// Nothing older is kept.
    pub at_start: bool,
}

/// Which of a turn's two runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RunKind {
    /// Reads what the message changes: no tools, no project.
    Ingest,
    /// Answers in words: read-only, in the project.
    Reply,
}

/// A run's answer, what it cost and how long it took.
#[derive(Debug, Clone)]
pub(super) struct RunOut {
    pub ops: Result<DoppelOps, String>,
    pub usage: RunUsage,
    pub ms: u64,
}

/// What a chat turn needs from outside the service: the app's state, a way
/// to say a project's thread changed, what the activity board shows, the
/// harness and the runs. raum's app in production ([`AppEnv`]); canned
/// answers in tests.
pub(super) trait ChatEnv: Clone + Send + Sync + 'static {
    /// Held while the turn runs.
    type Busy: Send;
    fn with_state<T>(&self, f: impl FnOnce(&AppHandleState) -> T) -> T;
    fn changed(&self, slug: &str);
    fn busy(&self, svc: &DoppelService, slug: &str) -> Self::Busy;
    fn harness(&self, cfg: &DoppelConfig, default: Option<AgentKind>) -> Option<AgentKind>;
    fn run(
        &self,
        svc: &DoppelService,
        kind: RunKind,
        job: Job,
        timeout: Duration,
    ) -> impl Future<Output = RunOut> + Send;
    /// Start what an accepted `Start` effect asks for, as the developer's
    /// own click on the card would, or the first read of an outcome the
    /// message opened. `Err` with the reason when it did not start; a run
    /// that fails later marks the effect itself
    /// ([`DoppelService::start_failed`]).
    fn start(
        &self,
        svc: &DoppelService,
        slug: &str,
        effect: &MessageEffect,
    ) -> impl Future<Output = Result<(), String>> + Send;
}

/// The running app.
pub(super) struct AppEnv<R: Runtime> {
    pub app: AppHandle<R>,
}

impl<R: Runtime> Clone for AppEnv<R> {
    fn clone(&self) -> Self {
        Self {
            app: self.app.clone(),
        }
    }
}

impl<R: Runtime> ChatEnv for AppEnv<R> {
    type Busy = ActivityGuard<R>;

    fn with_state<T>(&self, f: impl FnOnce(&AppHandleState) -> T) -> T {
        let state: tauri::State<'_, AppHandleState> = self.app.state();
        f(&state)
    }

    fn changed(&self, slug: &str) {
        emit_changed(&self.app, slug);
    }

    fn busy(&self, svc: &DoppelService, slug: &str) -> ActivityGuard<R> {
        svc.begin_activity(&self.app, slug, ActivityKind::Answering, None, None, false)
    }

    fn harness(&self, cfg: &DoppelConfig, default: Option<AgentKind>) -> Option<AgentKind> {
        resolve_observer_harness(cfg, default)
    }

    fn start(
        &self,
        svc: &DoppelService,
        slug: &str,
        effect: &MessageEffect,
    ) -> impl Future<Output = Result<(), String>> + Send {
        let start = match &effect.effect {
            Effect::Start { item_id, mode } => Some((item_id.clone(), *mode)),
            _ => None,
        };
        let (env, svc, slug, effect) =
            (self.clone(), svc.clone(), slug.to_string(), effect.clone());
        async move {
            match &effect.effect {
                Effect::Tasks {
                    title,
                    why,
                    prompt,
                    mode,
                    projects,
                } => {
                    let task = super::asked::Task {
                        title,
                        why,
                        prompt,
                        mode: *mode,
                        message_seq: effect.message_seq,
                    };
                    return super::asked::tasks(&env.app, &svc, &task, projects).await;
                }
                Effect::Updates { mode, projects } => {
                    return super::asked::updates(&env.app, &svc, *mode, projects).await;
                }
                // An outcome the message opened is read at once.
                Effect::Outcome {
                    outcome_id: Some(id),
                    ..
                } => {
                    reconcile_soon(&svc, &env.app, &slug, id);
                    return Ok(());
                }
                _ => {}
            }
            let Some((item, mode)) = start else {
                return Err("there is nothing to start".to_string());
            };
            match mode {
                EscalationMode::Research => {
                    if svc.researching(&slug).contains(&item) {
                        return Err(skip_text(RunSkip::AlreadyRunning).to_string());
                    }
                    env.start_research(&svc, &slug, &item, &effect);
                    Ok(())
                }
                EscalationMode::Fix => crate::commands::doppel::dispatch::dispatch_fix(
                    &env.app,
                    &slug,
                    &item,
                    crate::commands::doppel::dispatch::FixOrigin::User,
                )
                .await
                .map(|_| ()),
            }
        }
    }

    fn run(
        &self,
        svc: &DoppelService,
        _kind: RunKind,
        job: Job,
        timeout: Duration,
    ) -> impl Future<Output = RunOut> + Send {
        let svc = svc.clone();
        async move {
            let started = Instant::now();
            let (ops, usage) = match svc.exec(&job, timeout).await {
                Ok((stdout, last)) => (
                    HeadlessOutput::parse(job.harness, &stdout, last.as_deref()).map(|o| o.ops),
                    // Counted even when the answer was unusable.
                    RunUsage::parse(job.harness, &stdout),
                ),
                Err(e) => (Err(e), RunUsage::default()),
            };
            RunOut {
                ops,
                usage,
                ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            }
        }
    }
}

impl<R: Runtime> AppEnv<R> {
    /// An investigation, as `doppel_research` starts one: said in the
    /// thread, run in the background; a run that cannot start marks the
    /// effect failed.
    fn start_research(&self, svc: &DoppelService, slug: &str, item: &str, effect: &MessageEffect) {
        svc.post(
            slug,
            ThreadRole::Event,
            "Asked a stronger agent to look into this.",
            Some(item),
        );
        let (svc, app, slug, item, effect) = (
            svc.clone(),
            self.app.clone(),
            slug.to_string(),
            item.to_string(),
            effect.clone(),
        );
        tauri::async_runtime::spawn(async move {
            let what = super::Research::Item(item);
            if let Err(skip) = svc.research(&app, &slug, what, true).await
                && skip != RunSkip::AlreadyRunning
            {
                svc.start_failed(&slug, &effect, skip_text(skip));
                emit_changed(&app, &slug);
            }
        });
    }
}

/// How far an ingestion got.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ingested {
    /// Committed (now or before): start what it committed now that the
    /// developer typed themself (none when it was committed before: a
    /// start is lost to a crash, never made twice), then read the message's
    /// state again.
    Committed(Vec<MessageEffect>),
    /// The run failed and that is committed: answer anyway.
    RunFailed,
    /// Nothing more to do in this turn.
    Stopped,
}

/// What the ingestion was shown, kept for checking its answer.
#[derive(Debug)]
struct IngestPrep {
    harness: AgentKind,
    model: String,
    run_id: String,
    project_name: String,
    pasted: bool,
    card: Option<DoppelItem>,
    answered_outside: bool,
    rules: Vec<(String, String, Option<String>)>,
    situation: Situation,
    offset_min: i32,
    about: Option<String>,
    /// Every project doppel is on: where work meant for all of them goes.
    projects: Vec<ProjectRef>,
    /// The project's model and checks, read with the situation (empty under
    /// all projects): what a note and `wrong` are checked against. The commit applies them to the ledger loaded then.
    understanding: Understanding,
    probes: Vec<Probe>,
    /// The duty the row they chose Reply on tells of (no card): what a
    /// verdict on it decides (`work::apply_reply`).
    answered_duty: Option<String>,
    /// Whose words a result the message may hand doppel is in.
    delegating: Delegating,
}

/// Whose words a message is, as a result it may hand doppel reads them
/// (`outcome::read_delegation`), and whether an order in it waits for the
/// owner's click all the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Delegating {
    author: MessageAuthor,
    /// It may answer something else: a reply they chose on a row that is
    /// not doppel's own about a result, or one raum guessed on a duty's or
    /// a card's row.
    fail_closed: bool,
}

/// Whether `e` is the delegated result again as the ingestion read it: a
/// card (or work in every project) named for it, an aim or a promise of
/// it, or the release stage's level, which one result never changes.
fn absorbed(e: &Effect, terms: &DelegationTerms) -> bool {
    match e {
        Effect::Task { title, .. } | Effect::Tasks { title, .. } => absorbs(terms, title),
        Effect::Focus { text, .. } | Effect::Promise { text, .. } => absorbs(terms, text),
        Effect::Stage { stage, .. } => *stage == WorkStage::Release,
        _ => false,
    }
}

/// Leave out what [`absorbed`] says is the result again, and the start
/// that would have worked on a card left out, so the same order never
/// starts twice.
fn absorb(effects: &mut Vec<MessageEffect>, terms: &DelegationTerms) {
    let mut kept = Vec::with_capacity(effects.len());
    let mut after_dropped_task = false;
    for e in std::mem::take(effects) {
        let its_start = after_dropped_task
            && matches!(&e.effect, Effect::Start { item_id, .. } if item_id.is_empty());
        after_dropped_task = false;
        if its_start {
            continue;
        }
        if absorbed(&e.effect, terms) {
            after_dropped_task = matches!(e.effect, Effect::Task { .. });
            continue;
        }
        kept.push(e);
    }
    *effects = kept;
}

/// The checkout of project `slug` while doppel is on there: where an
/// outcome reads how the project proposes a release.
fn outcome_root<E: ChatEnv>(env: &E, slug: &str) -> Option<PathBuf> {
    env.with_state(|state| {
        let store = state.config_store.lock().ok()?;
        let project = store.effective_project(slug).ok().flatten()?;
        crate::commands::doppel::config_for_project(&store, slug)
            .enabled
            .then_some(project.root_path)
    })
}

/// What the answering run was shown, kept for applying its answer.
#[derive(Debug)]
struct ReplyPrep {
    harness: AgentKind,
    model: String,
    run_id: String,
    observe_auto: bool,
    outside_input: bool,
    /// Nothing was recorded for the message: "no answer" also means
    /// "nothing changed".
    nothing_recorded: bool,
}

/// Keep only the ops in `allowed` (compared trimmed, ignoring case).
pub(super) fn retain_ops(ops: &mut DoppelOps, allowed: &[&str]) {
    ops.ops
        .retain(|op| allowed.iter().any(|a| op.op.trim().eq_ignore_ascii_case(a)));
}

/// The global instructions as the ingestion is shown them for a message to
/// every project: each written instruction, and each watch switched off
/// everywhere, under an id of its own.
fn global_rules(global: &DoppelConfig) -> Vec<Rule> {
    let written = global
        .instructions
        .iter()
        .enumerate()
        .map(|(n, text)| Rule {
            id: format!("all-{}", n + 1),
            text: text.clone(),
            ..Rule::default()
        });
    let muted = global.muted.iter().map(|watch| Rule {
        id: format!("all-{watch}"),
        text: format!(
            "stop watching {}",
            raum_core::doppel::sources::source_label(watch)
        ),
        watch: Some(watch.clone()),
        ..Rule::default()
    });
    written.chain(muted).collect()
}

/// A project's own value for `capability` in its `project.toml`.
fn own_autonomy(store: &ConfigStore, slug: &str, capability: Capability) -> Option<Autonomy> {
    let overlay = store.read_project(slug).ok().flatten()?.doppel?;
    match capability {
        Capability::Research => overlay.research,
        Capability::Fix => overlay.fix,
        Capability::Observe => overlay.observe,
    }
}

/// Fill in what asking again before doppel does `capability` on its own
/// owes the config. A chat turn can only take a permission back: `auto`
/// becomes `ask` (a write is owed, place by place), `ask` stays (nothing to
/// write), and `off` stays off, refused, so asking can never raise it. For
/// every project, the global value and each project's own `auto` are
/// lowered.
pub(super) fn take_back(
    store: &ConfigStore,
    slug: &str,
    project: &str,
    capability: Capability,
    scope: MessageScope,
    e: &mut MessageEffect,
) {
    let lowered = match scope {
        MessageScope::Project => {
            let current = capability.of(&crate::commands::doppel::config_for_project(store, slug));
            ask_changes(&[capability], |_| current, slug, project)
                .into_iter()
                .next()
        }
        MessageScope::All => {
            let Ok(global) = store.read_config().map(|c| c.doppel) else {
                e.state = EffectState::Failed;
                e.note = Some("the settings could not be read".to_string());
                return;
            };
            let (auto, ask) = (
                autonomy_label(Autonomy::Auto),
                autonomy_label(Autonomy::Ask),
            );
            let mut before = serde_json::Map::new();
            let mut after = serde_json::Map::new();
            // The global value first: undoing restores it first too.
            if capability.of(&global) == Autonomy::Auto {
                before.insert(effects::EVERY_PROJECT.into(), auto.into());
                after.insert(effects::EVERY_PROJECT.into(), ask.into());
            }
            for other in store.list_project_slugs().unwrap_or_default() {
                let effective =
                    capability.of(&crate::commands::doppel::config_for_project(store, &other));
                if own_autonomy(store, &other, capability) == Some(Autonomy::Auto)
                    && effective == Autonomy::Auto
                {
                    before.insert(other.clone(), auto.into());
                    after.insert(other, ask.into());
                }
            }
            let effect = e.effect.clone();
            Some(if !before.is_empty() {
                MessageEffect {
                    before: Some(serde_json::Value::Object(before)),
                    after: Some(serde_json::Value::Object(after)),
                    pending_write: true,
                    ..MessageEffect::new(0, effect, EffectState::Applied, 0)
                }
            } else if capability.of(&global) == Autonomy::Off {
                MessageEffect::refused(
                    0,
                    effect,
                    effects::already_off(capability, "all projects"),
                    0,
                )
            } else {
                MessageEffect::new(0, effect, EffectState::Applied, 0)
            })
        }
    };
    if let Some(c) = lowered {
        e.state = c.state;
        e.before = c.before;
        e.after = c.after;
        e.note = c.note;
        e.pending_write = c.pending_write;
    }
}

/// A grant a stage's level needs and the developer has not given. A stage
/// only caps these; a chat message never gives one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Missing {
    /// Investigating on its own.
    Research,
    /// Starting (and so pushing) a fix on its own.
    Fix,
    /// A range of Dependabot updates it may merge.
    UpdateRange,
}

/// What keeps `level` for `stage` from meaning what it says, in `would`:
/// the settings in force once the level is set. Telling needs nothing.
fn missing_grant(would: &DoppelConfig, stage: WorkStage, level: Level) -> Option<Missing> {
    if level == Level::Tell {
        return None;
    }
    if level == Level::Prepare && would.research_for(stage) != Autonomy::Auto {
        return Some(Missing::Research);
    }
    let fixes = match level {
        Level::Tell => true,
        Level::Prepare => !stage.can_be_handled() || would.fix_for(stage) == Autonomy::Auto,
        Level::Handle => would.pushes_for(stage),
        Level::Merge => would.merges_for(stage),
    };
    if !fixes {
        return Some(Missing::Fix);
    }
    let range = level == Level::Merge
        && stage == WorkStage::Maintain
        && would.auto_merge_dependabot == DependabotMerge::Off;
    range.then_some(Missing::UpdateRange)
}

/// Why a stage was not raised in `place` (a project's name, or "all
/// projects"): the grant it would need, which no message gives.
fn missing_note(missing: Missing, stage: WorkStage, place: &str) -> String {
    let work = stage.work();
    match missing {
        Missing::Research => format!(
            "Not changed: in {place} I ask before every investigation, so I could not take \
             {work} further. Investigating on my own is a permission of its own, and a message \
             does not give it."
        ),
        Missing::Fix => format!(
            "Not changed: in {place} I ask before every fix, so I could not take {work} \
             further. Starting fixes on my own is a permission of its own, and a message does \
             not give it."
        ),
        Missing::UpdateRange => format!(
            "Not changed: in {place} no Dependabot update is in a range I may merge, so I could \
             not merge {work}. That range is a permission of its own, and a message does not \
             give it."
        ),
    }
}

/// What project `slug` would have in force with its own `stage` set to
/// `level`: its files read as they are, that one stage changed in its own.
fn project_with_stage(
    store: &ConfigStore,
    global: &DoppelConfig,
    slug: &str,
    stage: WorkStage,
    level: Level,
) -> DoppelConfig {
    let project = store.read_project(slug).ok().flatten();
    let repo = project
        .as_ref()
        .and_then(|p| store.read_raum_toml(&p.root_path).ok().flatten())
        .and_then(|r| r.doppel);
    let mut local = project.and_then(|p| p.doppel).unwrap_or_default();
    local
        .lifecycle
        .get_or_insert_with(LifecycleOverlay::default)
        .set(stage, Some(level));
    effective_doppel_config(global, Some(&local), repo.as_ref())
}

/// Fill in what a stage the developer set in the chat owes the config:
/// here, the project's own `[doppel.lifecycle]`; for every project, the
/// levels the setup saved, that one stage alone
/// ([`DoppelConfig::set_stage`]). Before the setup ran nothing is changed:
/// a stage alone would claim more than the switches let doppel do. A level
/// already in force writes nothing. A higher level never brings a grant
/// with it: where it would need one the developer has not given
/// (investigating or fixing on its own, a range of updates to merge), the
/// stage and the grants stay as they are and the receipt says why.
pub(super) fn set_stage(
    store: &ConfigStore,
    slug: &str,
    project: &str,
    stage: WorkStage,
    level: Level,
    scope: MessageScope,
    e: &mut MessageEffect,
) {
    let Ok(global) = store.read_config().map(|c| c.doppel) else {
        e.state = EffectState::Failed;
        e.note = Some("the settings could not be read".to_string());
        return;
    };
    let Some(levels) = global.lifecycle else {
        e.state = EffectState::Refused;
        e.note = Some(effects::NO_SETUP.to_string());
        return;
    };
    let refuse = |e: &mut MessageEffect, note: String| {
        e.state = EffectState::Refused;
        e.note = Some(note);
    };
    let raises = |from: Option<Level>| Some(level.min(stage.most())) > from;
    match scope {
        MessageScope::All => {
            if levels.level(stage) == level {
                return;
            }
            let mut would = global.clone();
            would.set_stage(stage, level);
            let would = effective_doppel_config(&would, None, None);
            if raises(Some(levels.level(stage).min(stage.most())))
                && let Some(missing) = missing_grant(&would, stage, level)
            {
                refuse(e, missing_note(missing, stage, "all projects"));
                return;
            }
            e.before = Some(effects::location(
                effects::EVERY_PROJECT,
                levels.level(stage).as_str(),
            ));
            e.after = Some(effects::location(effects::EVERY_PROJECT, level.as_str()));
            e.pending_write = true;
        }
        MessageScope::Project => {
            let current = crate::commands::doppel::config_for_project(store, slug);
            if current.level(stage) == Some(level) {
                return;
            }
            // Merging Dependabot updates starts for every project: a
            // project's stage never turns it on. Read from every project's
            // own setting, not this one's: a revert may have held this
            // project back, and its own words take it up again.
            if level == Level::Merge && stage == WorkStage::Maintain {
                let start = format!(
                    "Not changed: I merge Dependabot updates in no project now, so I could not \
                     start in {project} alone."
                );
                if global.auto_merge_dependabot == DependabotMerge::Off {
                    refuse(
                        e,
                        format!(
                            "{start} The range of updates I may merge is a permission of its \
                             own, and a message does not give it."
                        ),
                    );
                    return;
                }
                if levels.maintain != Level::Merge {
                    refuse(
                        e,
                        format!("{start} Say it for all projects, with @all, to change that."),
                    );
                    return;
                }
            }
            // What this project would do with it: a stage here cannot lift
            // what the grants in force hold back (asking before every fix,
            // after "ask me before you fix anything").
            let would = project_with_stage(store, &global, slug, stage, level);
            if raises(current.level(stage))
                && let Some(missing) = missing_grant(&would, stage, level)
            {
                refuse(e, missing_note(missing, stage, project));
                return;
            }
            let own = own_stage(store, slug, stage);
            e.before = Some(effects::location(
                slug,
                own.map_or(effects::INHERIT, Level::as_str),
            ));
            e.after = Some(effects::location(slug, level.as_str()));
            e.pending_write = true;
        }
    }
}

/// A project's own level for `stage` in its `project.toml`.
pub(super) fn own_stage(store: &ConfigStore, slug: &str, stage: WorkStage) -> Option<Level> {
    store
        .read_project(slug)
        .ok()
        .flatten()?
        .doppel?
        .lifecycle?
        .level(stage)
}

/// A project's own `research_web` in its `project.toml`.
fn own_research_web(store: &ConfigStore, slug: &str) -> Option<bool> {
    store
        .read_project(slug)
        .ok()
        .flatten()?
        .doppel?
        .research_web
}

/// Fill in what leaving the web out of research doppel starts on its own
/// owes the config. A chat turn only ever switches it off: where it is on,
/// a write to `off` is owed, place by place; where it is off already,
/// nothing is written and the receipt says so. For every project, the
/// global value and each project's own `on` are switched off. Switching it
/// on again is the developer's own act: Undo on this receipt, or the config.
pub(super) fn take_web_back(
    store: &ConfigStore,
    slug: &str,
    scope: MessageScope,
    e: &mut MessageEffect,
) {
    let (on, off) = (effects::WEB_ON, effects::WEB_OFF);
    let effective =
        |slug: &str| crate::commands::doppel::config_for_project(store, slug).research_web;
    let mut before = serde_json::Map::new();
    let mut after = serde_json::Map::new();
    match scope {
        MessageScope::Project => {
            if effective(slug) {
                before.insert(slug.into(), on.into());
                after.insert(slug.into(), off.into());
            }
        }
        MessageScope::All => {
            let Ok(global) = store.read_config().map(|c| c.doppel) else {
                e.state = EffectState::Failed;
                e.note = Some("the settings could not be read".to_string());
                return;
            };
            // The global value first: undoing restores it first too.
            if global.research_web {
                before.insert(effects::EVERY_PROJECT.into(), on.into());
                after.insert(effects::EVERY_PROJECT.into(), off.into());
            }
            for other in store.list_project_slugs().unwrap_or_default() {
                if own_research_web(store, &other) == Some(true) && effective(&other) {
                    before.insert(other.clone(), on.into());
                    after.insert(other, off.into());
                }
            }
        }
    }
    e.state = EffectState::Applied;
    if before.is_empty() {
        e.before = None;
        e.after = None;
        e.pending_write = false;
    } else {
        e.before = Some(serde_json::Value::Object(before));
        e.after = Some(serde_json::Value::Object(after));
        e.pending_write = true;
    }
}

/// An instruction for every project: what it owes `config.toml`, given the
/// global lists as they will be once the effects before it are written
/// (`planned`, updated), so a second identical one in a message is a
/// duplicate.
pub(super) fn owe_global_instruction(planned: &mut DoppelConfig, e: &mut MessageEffect) {
    let Effect::Instruction { text, watch, .. } = &mut e.effect else {
        return;
    };
    // `config.toml` keeps it on one line, its spaces tidied.
    *text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (text, watch) = (text.clone(), watch.clone());
    let refusal = if instruction_present(planned, &text, watch.as_deref()) {
        Some(Refusal::Duplicate)
    } else if watch.is_none() && planned.instructions.len() >= 30 {
        Some(Refusal::Full)
    } else {
        None
    };
    match refusal.and_then(|r| effects::rule_refused(r, &text)) {
        Some(note) => {
            e.state = EffectState::Refused;
            e.note = Some(note);
        }
        None => {
            set_global_rule(planned, &text, watch.as_deref(), true);
            e.before = Some(effects::location(effects::EVERY_PROJECT, effects::ABSENT));
            e.after = Some(effects::location(effects::EVERY_PROJECT, effects::PRESENT));
            e.pending_write = true;
        }
    }
}

/// Dropping an instruction for every project: what it owes `config.toml`,
/// or refused when there is none such.
pub(super) fn owe_global_unrule(planned: &mut DoppelConfig, e: &mut MessageEffect) {
    let Effect::Unrule { text, watch, .. } = &e.effect else {
        return;
    };
    let (text, watch) = (text.clone(), watch.clone());
    if unrule_target_present(planned, &text, watch.as_deref()) {
        set_global_rule(planned, &text, watch.as_deref(), false);
        e.before = Some(effects::location(effects::EVERY_PROJECT, effects::PRESENT));
        e.after = Some(effects::location(effects::EVERY_PROJECT, effects::ABSENT));
        e.pending_write = true;
    } else {
        e.state = EffectState::Refused;
        e.note = Some(effects::unrule_refused(Refusal::NotFound, &text).unwrap_or_default());
    }
}

/// Fill in what each applied config-side effect ([`writes_config`]) owes
/// the config files. Nothing is written here.
pub(super) fn owe_config(
    config: &Mutex<ConfigStore>,
    slug: &str,
    project: &str,
    effects: &mut [MessageEffect],
) {
    let owing = |e: &MessageEffect| e.state == EffectState::Applied && writes_config(&e.effect);
    if !effects.iter().any(owing) {
        return;
    }
    let store = config.lock();
    let mut planned = store
        .as_ref()
        .ok()
        .and_then(|s| s.read_config().ok())
        .map(|c| c.doppel);
    for e in effects.iter_mut().filter(|e| owing(e)) {
        let (Ok(store), Some(planned)) = (store.as_ref(), planned.as_mut()) else {
            e.state = EffectState::Failed;
            e.note = Some("the settings could not be read".to_string());
            continue;
        };
        match e.effect.clone() {
            Effect::Ask { capability, scope } => {
                take_back(store, slug, project, capability, scope, e);
            }
            Effect::WebOff { scope } => take_web_back(store, slug, scope, e),
            Effect::Stage {
                stage,
                level,
                scope,
            } => set_stage(store, slug, project, stage, level, scope, e),
            Effect::Instruction { .. } => owe_global_instruction(planned, e),
            Effect::Unrule { .. } => owe_global_unrule(planned, e),
            _ => {}
        }
    }
}

/// The rows a committed message posts: one receipt for everything that
/// does not wait for the developer, then one question per effect that
/// does. Each answers the message, explicitly, from the ingestion run.
fn receipt_rows(
    effects: &[MessageEffect],
    message: &ThreadMessage,
    project: &str,
    card: Option<&DoppelItem>,
    run_id: &str,
    offset_min: i32,
    now: u64,
) -> Vec<ReceiptRow> {
    let title_of = |id: &str| {
        effects
            .iter()
            .find_map(|e| match &e.effect {
                Effect::Task {
                    title,
                    item_id: Some(item),
                    ..
                } if item == id => Some(title.clone()),
                _ => None,
            })
            .or_else(|| card.filter(|c| c.id == id).map(|c| c.title.clone()))
    };
    let row = |text: String, item_id: Option<String>| ThreadMessage {
        at_ms: now,
        role: ThreadRole::Doppel,
        text,
        item_id,
        reply_to: Some(message.seq),
        reply_certainty: Some(ReplyCertainty::Explicit),
        run_id: Some(run_id.to_string()),
        ..ThreadMessage::default()
    };
    let (waiting, rest): (Vec<&MessageEffect>, Vec<&MessageEffect>) = effects
        .iter()
        .partition(|e| e.state == EffectState::Awaiting);
    let mut rows = Vec::new();
    if !rest.is_empty() {
        let owned: Vec<MessageEffect> = rest.iter().map(|e| (*e).clone()).collect();
        let lines = receipt_lines(&owned, project, title_of, offset_min);
        if !lines.is_empty() {
            rows.push(ReceiptRow {
                message: row(lines.join("\n"), None),
                ords: rest.iter().map(|e| e.ord).collect(),
            });
        }
    }
    for e in waiting {
        rows.push(ReceiptRow {
            message: row(
                question_text(e, project, title_of, offset_min),
                e.effect.item_id().map(str::to_string),
            ),
            ords: vec![e.ord],
        });
    }
    rows
}

/// Whether a chat answer is shown text written outside the team: a report
/// from a watch the developer did not vouch for (`shown`), or a live card
/// raised from such text. A `DOPPEL.md` and the committed instructions
/// reach it only as the developer approved them (plan 70 A6), and then they
/// are project text.
pub(super) fn outside_input<'a>(
    cfg: &DoppelConfig,
    ledger: &Ledger,
    mut shown: impl Iterator<Item = &'a JournalEntry>,
) -> bool {
    shown.any(|e| {
        e.kind == JournalKind::Fact && raum_core::doppel::sources::outside_written(&e.session, cfg)
    }) || ledger
        .items
        .iter()
        .any(|i| i.status.is_live() && i.outside_input)
}

impl DoppelService {
    /// The developer wrote to doppel: store the message, journal it and
    /// start its turn. Returns its seq at once.
    pub fn send<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        m: &Outgoing,
    ) -> Result<u64, RunSkip> {
        let env = AppEnv { app: app.clone() };
        let message = self.store_outgoing(&env, slug, m, now_ms())?;
        self.spawn_turn(env, slug, message.seq);
        Ok(message.seq)
    }

    /// Store the developer's message: `Pending`, with its scope and what it
    /// answers. `UnknownProject` for a project raum does not know,
    /// `Disabled` when doppel is off there, `NotSaved` when it could not be
    /// written. Nothing is asked of a model here.
    pub(super) fn store_outgoing<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        m: &Outgoing,
        now: u64,
    ) -> Result<ThreadMessage, RunSkip> {
        env.with_state(|state| {
            let store = state.config_store.lock().map_err(|_| RunSkip::Disabled)?;
            store
                .effective_project(slug)
                .ok()
                .flatten()
                .ok_or(RunSkip::UnknownProject)?;
            if crate::commands::doppel::config_for_project(&store, slug).enabled {
                Ok(())
            } else {
                Err(RunSkip::Disabled)
            }
        })?;
        let message = self.take_message(slug, &m.text, m.scope, m.reply_to.as_ref(), now)?;
        self.append_journal(
            slug,
            JournalEntry {
                at_ms: now,
                kind: JournalKind::UserMessage,
                text: redact_text(m.text.trim()),
                ..JournalEntry::default()
            },
        );
        env.changed(slug);
        Ok(message)
    }

    /// Run message `seq`'s turn in the background.
    pub(super) fn spawn_turn<E: ChatEnv>(&self, env: E, slug: &str, seq: u64) {
        let (svc, slug) = (self.clone(), slug.to_string());
        tauri::async_runtime::spawn(async move {
            svc.chat_turn(&env, &slug, seq).await;
        });
    }

    /// The lock that keeps a project's chat turns one at a time.
    fn chat_lock(&self, slug: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut chats = self
            .inner
            .chats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        chats.entry(slug.to_string()).or_default().clone()
    }

    /// The turn of the developer's message `seq`, from wherever it stopped:
    /// a pending message is read for what it changes (once per turn), one
    /// that is answering gets its answer, anything else is left alone. One
    /// turn per project at a time; a look neither waits for it nor it for a
    /// look.
    pub(super) async fn chat_turn<E: ChatEnv>(&self, env: &E, slug: &str, seq: u64) {
        let lock = self.chat_lock(slug);
        let _turn = lock.lock().await;
        let _busy = env.busy(self, slug);
        let mut ingested = false;
        loop {
            let Some(message) = self
                .thread_message(slug, seq)
                .filter(|m| m.role == ThreadRole::User)
            else {
                return;
            };
            match message.ingest {
                Some(IngestState::Pending) if !ingested => {
                    ingested = true;
                    match self.ingest(env, slug, &message).await {
                        Ingested::Committed(to_start) => {
                            self.start_committed(env, slug, &to_start).await;
                        }
                        Ingested::RunFailed => {
                            self.answer(env, slug, &message, true).await;
                            return;
                        }
                        Ingested::Stopped => return,
                    }
                }
                Some(IngestState::Answering) => {
                    self.answer(env, slug, &message, false).await;
                    return;
                }
                _ => return,
            }
        }
    }

    /// Read the message for what it changes and commit that.
    async fn ingest<E: ChatEnv>(&self, env: &E, slug: &str, message: &ThreadMessage) -> Ingested {
        let prepared = {
            let (svc, env, slug, message) =
                (self.clone(), env.clone(), slug.to_string(), message.clone());
            tauri::async_runtime::spawn_blocking(move || svc.prepare_ingest(&env, &slug, &message))
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        };
        let ran = match prepared {
            Ok((job, prep)) => Ok((
                prep,
                env.run(self, RunKind::Ingest, job, INGEST_TIMEOUT).await,
            )),
            Err(e) => Err(e),
        };
        let (svc, env, slug, message) =
            (self.clone(), env.clone(), slug.to_string(), message.clone());
        tauri::async_runtime::spawn_blocking(move || svc.finish_ingest(&env, &slug, &message, ran))
            .await
            .unwrap_or(Ingested::Stopped)
    }

    /// Everything the ingestion is shown, read now; the run that reads it.
    fn prepare_ingest<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        message: &ThreadMessage,
    ) -> Result<(Job, IngestPrep), String> {
        let now = now_ms();
        let (cfg, project, global) = env.with_state(|state| {
            let store = state
                .config_store
                .lock()
                .map_err(|_| skip_text(RunSkip::Disabled).to_string())?;
            let project = store
                .effective_project(slug)
                .ok()
                .flatten()
                .ok_or_else(|| skip_text(RunSkip::UnknownProject).to_string())?;
            let cfg = crate::commands::doppel::config_for_project(&store, slug);
            let global = store.read_config().map(|c| c.doppel).unwrap_or_default();
            Ok::<_, String>((cfg, project, global))
        })?;
        if !cfg.enabled {
            return Err(skip_text(RunSkip::Disabled).to_string());
        }
        let harness = env
            .harness(&cfg, project.agent_defaults.default)
            .ok_or_else(|| skip_text(RunSkip::NoHarness).to_string())?;
        let model = cfg
            .model_for(harness)
            .cloned()
            .or_else(|| default_observer_model(harness));
        let ledger = self.ledger(slug);
        let offset_min = watch::local_utc_offset() / 60;
        let answered = message
            .reply_to
            .and_then(|seq| self.thread_message(slug, seq));
        let card = message
            .item_id
            .clone()
            .or_else(|| answered.as_ref().and_then(|a| a.item_id.clone()))
            .and_then(|id| ledger.items.iter().find(|i| i.id == id).cloned());
        // A promise is about the duty the row it answers tells of, only
        // when they chose Reply on that row.
        let answered_duty = answered
            .as_ref()
            .filter(|_| message.reply_certainty == Some(ReplyCertainty::Explicit))
            .and_then(|a| a.duty_id.clone())
            .and_then(|id| {
                self.store
                    .duties(slug, DutyFilter::All)
                    .into_iter()
                    .find(|d| d.id == id)
            });
        let about = answered_duty.as_ref().map(|d| d.subject.clone());
        let rules = match message.scope {
            MessageScope::Project => ledger.rules.clone(),
            MessageScope::All => global_rules(&global),
        };
        let watches = watch_choices(raum_core::doppel::sources::declared_stages(&cfg).into_keys());
        let (focus, offered) = match message.scope {
            MessageScope::Project => (
                ingest_focus(&ledger.situation, now, offset_min),
                offered_commitments(&ledger.situation, offset_min),
            ),
            MessageScope::All => (None, Vec::new()),
        };
        // How the project works: only a message to the project may note or
        // correct it.
        let (understanding, probes) = match message.scope {
            MessageScope::Project => (
                ledger.understanding.clone(),
                ledger.knowledge.probes.clone(),
            ),
            MessageScope::All => (Understanding::default(), Vec::new()),
        };
        let entries = offered_entries(&understanding, &message.text);
        let projects = env.with_state(|state| {
            DoppelService::active_projects_in(state)
                .into_iter()
                .map(|(slug, _, _)| ProjectRef {
                    name: project_name(&state.config_store, &slug),
                    slug,
                })
                .collect::<Vec<_>>()
        });
        let today = today_line(now, offset_min);
        let prompt = build_ingest_prompt(&IngestInput {
            project_name: &project.name,
            scope: message.scope,
            today: &today,
            message: &message.text,
            answered: (answered.is_some() || card.is_some()).then(|| {
                (
                    answered.as_ref().map_or("", |a| a.text.as_str()),
                    card.as_ref(),
                )
            }),
            certainty: message.reply_certainty,
            rules: &rules,
            watches: &watches,
            focus,
            offered: &offered,
            entries: &entries,
        });
        let scratch = self.run_dir(slug);
        // No tools, in its own empty directory: it sees only the prompt.
        let spec = headless_spec(
            harness,
            HeadlessMode::Digest {
                schema: &ingest_schema(),
            },
            model.as_ref(),
            INGEST_SYSTEM_PROMPT,
            &prompt,
            &project.root_path,
            &scratch,
        )
        .ok_or_else(|| skip_text(RunSkip::NoHarness).to_string())?;
        let card_is_none = card.is_none();
        let delegating = self.delegating(slug, message, answered.as_ref(), card.as_ref());
        let prep = IngestPrep {
            harness,
            model: spec.model.clone(),
            run_id: new_run_id(now),
            project_name: project.name.clone(),
            pasted: looks_pasted(&message.text),
            answered_outside: card.as_ref().is_some_and(|c| c.outside_input),
            card,
            rules: rules.into_iter().map(|r| (r.id, r.text, r.watch)).collect(),
            situation: ledger.situation,
            offset_min,
            about,
            projects,
            understanding,
            probes,
            answered_duty: answered_duty.filter(|_| card_is_none).map(|d| d.id),
            delegating,
        };
        Ok((
            Job {
                harness,
                spec,
                scratch,
            },
            prep,
        ))
    }

    /// Check the ingestion's answer and commit it: the effects, the ledger
    /// they changed, the receipt and the message's state, in one
    /// transaction; then the config writes it owes.
    fn finish_ingest<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        message: &ThreadMessage,
        ran: Result<(IngestPrep, RunOut), String>,
    ) -> Ingested {
        let now = now_ms();
        let (prep, out) = match ran {
            Ok(ran) => ran,
            Err(e) => return self.ingest_failed(env, slug, message, None, &e),
        };
        let record = RunRecord {
            at_ms: now,
            kind: Some(ActivityKind::Answering),
            manual: true,
            harness: Some(prep.harness),
            model: prep.model.clone(),
            cost_usd: out.usage.cost_usd,
            estimated_cost_usd: out.usage.estimate(
                prep.harness,
                &prep.model,
                &env.with_state(super::run_prices),
            ),
            input_tokens: out.usage.input_tokens + out.usage.cached_tokens,
            output_tokens: out.usage.output_tokens,
            duration_ms: out.ms,
            id: prep.run_id.clone(),
            ..RunRecord::default()
        };
        let ops = match out.ops {
            Ok(ops) => ops,
            Err(e) => {
                let run = (&prep, record);
                return self.ingest_failed(env, slug, message, Some(run), &e);
            }
        };
        let watch_ok = |w: &str| raum_core::doppel::sources::is_source_id(w);
        let facts = IngestFacts {
            message_seq: message.seq,
            scope: message.scope,
            project_slug: slug,
            project_name: &prep.project_name,
            projects: &prep.projects,
            pasted: prep.pasted,
            certainty: message.reply_certainty,
            answered_card: prep.card.as_ref(),
            answered_outside: prep.answered_outside,
            rules: &prep.rules,
            watch_ok: &watch_ok,
            situation: &prep.situation,
            offset_min: prep.offset_min,
            about: prep.about.clone(),
            message: &message.text,
            understanding: &prep.understanding,
            probes: &prep.probes,
        };
        let result = effects_from_ingest(&ops, &facts, now);
        let mut effects = result.effects;
        // A result it hands doppel is answered by code alone: the receipt,
        // the one question or the terms to confirm, and no answering run.
        let delegated = self.delegate(env, slug, message, &prep, &mut effects, now);
        if let Some(duty_id) = &prep.answered_duty {
            self.decide_duty(slug, duty_id, &message.text, &mut effects, now);
        }
        env.with_state(|state| {
            owe_config(&state.config_store, slug, &prep.project_name, &mut effects);
        });
        let state = if (result.wants_reply && !delegated) || effects.is_empty() {
            IngestState::Answering
        } else {
            IngestState::Done
        };
        let offset_min = prep.offset_min;
        let committed = self.commit_chat_turn(
            slug,
            message.seq,
            |ledger, now| {
                let ctx = ApplyCtx {
                    message,
                    clicked: false,
                    offset_min,
                };
                apply_all(&mut effects, ledger, &ctx, now);
                for e in &effects {
                    // They want to be asked: not offered again by itself.
                    if let (EffectState::Applied, Effect::Ask { capability, .. }) =
                        (e.state, &e.effect)
                        && !ledger.keep_asking.iter().any(|k| k == capability.key())
                    {
                        ledger.keep_asking.push(capability.key().to_string());
                    }
                    // An investigation they typed is their own click, as on
                    // the card: trust counts it.
                    if let (
                        EffectState::Applied,
                        Effect::Start {
                            item_id,
                            mode: EscalationMode::Research,
                        },
                    ) = (e.state, &e.effect)
                        && let Some(item) = ledger.item_mut(item_id)
                    {
                        item.research_requested = true;
                    }
                }
                let mut record = record;
                record.outcome = if effects.iter().any(|e| e.state == EffectState::Applied) {
                    RunOutcome::Changed
                } else {
                    RunOutcome::Nothing
                };
                ledger.record_run(record);
                effects
            },
            |effects| {
                receipt_rows(
                    effects,
                    message,
                    &prep.project_name,
                    prep.card.as_ref(),
                    &prep.run_id,
                    offset_min,
                    now,
                )
            },
            Some(state),
        );
        match committed {
            Ok(TurnWritten::Now { effects, .. }) => {
                env.changed(slug);
                if effects.iter().any(|e| e.pending_write) {
                    env.with_state(|s| self.write_owed(&s.config_store, slug, &effects));
                    env.changed(slug);
                }
                Ingested::Committed(effects)
            }
            Ok(TurnWritten::Already) => Ingested::Committed(Vec::new()),
            Err(TurnFailed { error, mut effects }) => {
                warn!(project = slug, error = %error, "doppel: a message's changes could not be saved");
                effects::mark_failed(&mut effects, &error, now_ms());
                let lines = receipt_lines(&effects, &prep.project_name, |_| None, offset_min);
                let text = if lines.is_empty() {
                    effects::failed_line(&short_reason(&error))
                } else {
                    lines.join("\n")
                };
                let receipt = ReceiptRow {
                    message: ThreadMessage {
                        at_ms: now_ms(),
                        role: ThreadRole::Doppel,
                        text,
                        reply_to: Some(message.seq),
                        reply_certainty: Some(ReplyCertainty::Explicit),
                        run_id: Some(prep.run_id.clone()),
                        ..ThreadMessage::default()
                    },
                    ords: effects.iter().map(|e| e.ord).collect(),
                };
                let written = {
                    let _io = self.inner.io.lock();
                    self.store.commit_turn(
                        slug,
                        TurnWrite {
                            message_seq: message.seq,
                            ledger: None,
                            effects,
                            receipts: vec![receipt],
                            ingest: Some(IngestState::Failed),
                        },
                    )
                };
                match written {
                    Ok(_) => env.changed(slug),
                    // It stays pending: the next start tries it again.
                    Err(e) => {
                        warn!(project = slug, error = %e, "doppel: a message's failure could not be saved");
                    }
                }
                Ingested::Stopped
            }
        }
    }

    /// A verdict on the duty the developer replied to decides it
    /// (`work::apply_reply`): written to the duty first, and the effect
    /// says so; one the duty does not take stays recorded. `wrong` carries
    /// their message as the correction (the ingestion keeps a note only for
    /// `corrected`). Nothing starts, nothing is spent or granted. A crash
    /// before the turn's commit reads the message again: a settled duty
    /// takes no second verdict.
    fn decide_duty(
        &self,
        slug: &str,
        duty_id: &str,
        said: &str,
        effects: &mut [MessageEffect],
        now: u64,
    ) {
        for e in effects
            .iter_mut()
            .filter(|e| e.state == EffectState::Recorded)
        {
            let Effect::Verdict {
                verdict,
                item_id: None,
                correction,
                duty_id: on,
                ..
            } = &mut e.effect
            else {
                continue;
            };
            let text = match verdict {
                VerdictKind::Wrong => Some(said),
                _ => correction.as_deref(),
            };
            let mut taken = false;
            let written = self.store.update_duty(slug, duty_id, now, |d| {
                taken = work::apply_reply(d, *verdict, text, now);
                taken
            });
            match written {
                Ok(Some(_)) if taken => {
                    *on = Some(duty_id.to_string());
                    e.state = EffectState::Applied;
                    e.updated_at_ms = now;
                }
                Ok(_) => {}
                Err(err) => {
                    warn!(error = %err, project = slug, "doppel: a reply to a duty not saved");
                }
            }
        }
    }

    /// Whose words message `message` is, for [`Self::delegate`]. A reply
    /// they chose on a duty's or a card's row is no order (a reply never
    /// starts a result); pasted or quoted text, or a reply to text written
    /// outside the team, only proposes terms. Any other reply waits for
    /// their click as well, except one they chose on doppel's own row about
    /// a result (its one question): there a message that says the whole
    /// order again is their order.
    fn delegating(
        &self,
        slug: &str,
        message: &ThreadMessage,
        answered: Option<&ThreadMessage>,
        card: Option<&DoppelItem>,
    ) -> Delegating {
        let explicit = message.reply_certainty == Some(ReplyCertainty::Explicit);
        let on_duty = message.item_id.is_some()
            || card.is_some()
            || answered.is_some_and(|a| a.duty_id.is_some());
        // Quoted lines are someone else's words, as pasted text is.
        let quoted = message
            .text
            .lines()
            .any(|l| l.trim_start().starts_with('>'));
        let author = if explicit && on_duty {
            MessageAuthor::DutyReply
        } else if looks_pasted(&message.text) || quoted {
            MessageAuthor::Pasted
        } else if card.is_some_and(|c| c.outside_input) {
            MessageAuthor::ReplyToOutside
        } else {
            MessageAuthor::Typed
        };
        let replied = message.reply_to.is_some() || message.item_id.is_some();
        let restates = explicit && answered.is_some_and(|a| self.tells_of_outcome(slug, a));
        Delegating {
            author,
            fail_closed: replied && !restates && (explicit || on_duty),
        }
    }

    /// Is `row` doppel's own row about a result a message handed it: the
    /// receipt, the one question, or the terms it proposed?
    fn tells_of_outcome(&self, slug: &str, row: &ThreadMessage) -> bool {
        row.role == ThreadRole::Doppel
            && row.reply_to.is_some_and(|seq| {
                self.store.effects_for(slug, seq).iter().any(|e| {
                    e.receipt_seq == Some(row.seq) && matches!(e.effect, Effect::Outcome { .. })
                })
            })
    }

    /// The result message `message` hands doppel, read by code alone
    /// (`outcome::read_delegation`), as one [`Effect::Outcome`] after what
    /// else the ingestion read, which loses what is that result again
    /// ([`absorb`]). The owner's own typed order, when it is all the
    /// message asks, is taken on at once ([`Self::take_on`], before the
    /// turn's commit, once per message); proposed terms wait for their
    /// click; a missing project, version or day gets the one question; a
    /// result for another project is sent to its own chat; a goal doppel
    /// cannot own yet gets the alternative, when nothing else was read.
    /// `true` when such an effect answers the message.
    fn delegate<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        message: &ThreadMessage,
        prep: &IngestPrep,
        effects: &mut Vec<MessageEffect>,
        now: u64,
    ) -> bool {
        let here = ProjectRef {
            slug: slug.to_string(),
            name: prep.project_name.clone(),
        };
        let read = read_delegation(&DelegationInput {
            text: &message.text,
            author: prep.delegating.author,
            project: (message.scope == MessageScope::Project).then_some(&here),
            projects: &prep.projects,
            // The day it says is the one it meant when it was sent.
            now_ms: if message.at_ms == 0 {
                now
            } else {
                message.at_ms
            },
            utc_offset_minutes: prep.offset_min,
        });
        let ordered = matches!(read, DelegationRead::Accept(_));
        let outcome = |terms| Effect::Outcome {
            terms,
            outcome_id: None,
        };
        let effect = match read {
            DelegationRead::NotOne(_) => return false,
            DelegationRead::Unsupported(_) if !effects.is_empty() => return false,
            DelegationRead::Unsupported(alternative) => MessageEffect::refused(
                message.seq,
                outcome(DelegationTerms::default()),
                alternative,
                now,
            ),
            DelegationRead::Clarify(clarify) => {
                let version = message
                    .text
                    .split_whitespace()
                    .find_map(version_token)
                    .unwrap_or_default();
                absorb(
                    effects,
                    &DelegationTerms {
                        version,
                        ..DelegationTerms::default()
                    },
                );
                let question = format!("{} {RESTATE}", clarify.question());
                MessageEffect::refused(
                    message.seq,
                    outcome(DelegationTerms::default()),
                    question,
                    now,
                )
            }
            DelegationRead::Accept(terms) | DelegationRead::Confirm(terms) => {
                absorb(effects, &terms);
                // It asks more than the result: each part as its own rules
                // say, and the result waits for their click.
                let mixed = effects
                    .iter()
                    .any(|e| matches!(e.state, EffectState::Applied | EffectState::Awaiting));
                let elsewhere = (terms.project_slug != slug).then(|| terms.project_name.clone());
                let mut e =
                    MessageEffect::new(message.seq, outcome(terms), EffectState::Awaiting, now);
                if let Some(name) = elsewhere {
                    e.state = EffectState::Refused;
                    e.note = Some(format!(
                        "Say this in {name}'s own chat: I keep a result with its project."
                    ));
                } else if ordered && !prep.delegating.fail_closed && !mixed {
                    let root = outcome_root(env, slug);
                    self.take_on(&mut e, slug, root.as_deref(), MessageAuthor::Typed, now);
                }
                e
            }
        };
        effects.push(effect);
        for (ord, e) in effects.iter_mut().enumerate() {
            e.ord = u32::try_from(ord).unwrap_or(u32::MAX);
            e.message_seq = message.seq;
            e.asked = e.state == EffectState::Awaiting;
        }
        true
    }

    /// Take on the terms of outcome effect `e` (`outcome::accept_in`): it
    /// becomes `Applied`, with the receipt code made from the record as its
    /// note and the outcome it opened, or `Refused` with why not. Nothing
    /// is granted: every preparation still passes the project's settings,
    /// the budget and the pace.
    fn take_on(
        &self,
        e: &mut MessageEffect,
        slug: &str,
        root: Option<&Path>,
        author: MessageAuthor,
        now: u64,
    ) {
        let seq = e.message_seq;
        let Effect::Outcome { terms, outcome_id } = &mut e.effect else {
            return;
        };
        let (state, note, opened) = self.accept_terms(slug, root, terms, seq, author, now);
        *outcome_id = opened;
        e.state = state;
        e.note = Some(note);
        e.updated_at_ms = now;
    }

    /// [`Self::take_on`]'s answer: the effect's state, its note, and the
    /// outcome message `seq` opened. A message opens one outcome once: a
    /// replay (its turn, or the click, cut short before its commit) finds
    /// the one it opened and gives its receipt again.
    fn accept_terms(
        &self,
        slug: &str,
        root: Option<&Path>,
        terms: &DelegationTerms,
        seq: u64,
        author: MessageAuthor,
        now: u64,
    ) -> (EffectState, String, Option<String>) {
        if let Some(due) = terms.due.as_ref().filter(|d| d.due_ms < now) {
            let question = Clarify::Date(due.said.clone()).question();
            return (EffectState::Refused, question, None);
        }
        let Some(root) = root else {
            return (EffectState::Refused, OUTCOME_OFF.to_string(), None);
        };
        if let Some(o) = self
            .store
            .outcomes(slug, OutcomeFilter::All)
            .into_iter()
            .find(|o| o.source.message_seq == Some(seq))
        {
            return (
                EffectState::Applied,
                outcome_rules::receipt(&o, now),
                Some(o.id),
            );
        }
        let source = OutcomeSource {
            message_seq: Some(seq),
            origin: if author == MessageAuthor::Confirmed {
                Origin::DeveloperClick
            } else {
                Origin::DeveloperTyped
            },
            author,
            said: terms.said.clone(),
            at_ms: now,
        };
        match accept_in(self.store(), slug, Some(root), terms.clone(), source, now) {
            Ok(reply) if reply.opened.is_some() => (EffectState::Applied, reply.text, reply.opened),
            // The same result is open already: it keeps this order too.
            Ok(reply)
                if self
                    .store
                    .outcomes(slug, OutcomeFilter::Live)
                    .iter()
                    .any(|o| o.terms.version == terms.version) =>
            {
                (EffectState::Applied, reply.text, None)
            }
            Ok(reply) => (EffectState::Refused, reply.text, None),
            Err(why) => (
                EffectState::Refused,
                format!("I can't take this on: {why}."),
                None,
            ),
        }
    }

    /// The ingestion did not run, or failed: say so under the message, which
    /// becomes `Failed` (Send again), in one commit with the run's record.
    /// A run that failed is answered anyway; one that never ran is not.
    fn ingest_failed<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        message: &ThreadMessage,
        run: Option<(&IngestPrep, RunRecord)>,
        error: &str,
    ) -> Ingested {
        warn!(project = slug, error = %error, "doppel: a message could not be read for changes");
        let ran = run.is_some();
        let run_id = run.as_ref().map(|(prep, _)| prep.run_id.clone());
        let event = ThreadMessage {
            at_ms: now_ms(),
            role: ThreadRole::Event,
            text: format!(
                "I could not read this message for changes ({}). Send it again from its ⋯ menu.",
                short_reason(error)
            ),
            reply_to: Some(message.seq),
            reply_certainty: Some(ReplyCertainty::Explicit),
            run_id,
            ..ThreadMessage::default()
        };
        let committed = self.commit_chat_turn(
            slug,
            message.seq,
            |ledger, _| {
                if let Some((_, mut record)) = run {
                    record.outcome = RunOutcome::Failed;
                    record.error = Some(error.to_string());
                    ledger.record_run(record);
                }
                Vec::new()
            },
            |_| {
                vec![ReceiptRow {
                    message: event,
                    ords: Vec::new(),
                }]
            },
            Some(IngestState::Failed),
        );
        match committed {
            Ok(TurnWritten::Now { .. }) => {
                env.changed(slug);
                if ran {
                    Ingested::RunFailed
                } else {
                    Ingested::Stopped
                }
            }
            Ok(TurnWritten::Already) => Ingested::Committed(Vec::new()),
            Err(TurnFailed { error, .. }) => {
                warn!(project = slug, error = %error, "doppel: a message's failure could not be saved");
                Ingested::Stopped
            }
        }
    }

    /// Answer the message in words, read-only, and post the answer (which
    /// finishes the message).
    async fn answer<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        message: &ThreadMessage,
        ingest_failed: bool,
    ) {
        let prepared = {
            let (svc, env, slug, message) =
                (self.clone(), env.clone(), slug.to_string(), message.clone());
            tauri::async_runtime::spawn_blocking(move || {
                svc.prepare_reply(&env, &slug, &message, ingest_failed)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
        };
        let ran = match prepared {
            Ok((job, prep)) => Ok((prep, env.run(self, RunKind::Reply, job, RUN_TIMEOUT).await)),
            Err(e) => Err(e),
        };
        let (svc, env, slug, message) =
            (self.clone(), env.clone(), slug.to_string(), message.clone());
        let _ = tauri::async_runtime::spawn_blocking(move || {
            svc.finish_reply(&env, &slug, &message, ran);
        })
        .await;
    }

    /// The answering run: what a look is shown of the project, but no
    /// journal and no thread; the conversation assembled by code instead,
    /// what was recorded for the message and what learned mutes hold back.
    fn prepare_reply<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        message: &ThreadMessage,
        ingest_failed: bool,
    ) -> Result<(Job, ReplyPrep), String> {
        let now = now_ms();
        let (cfg, project, sessions) = env.with_state(|state| {
            let store = state
                .config_store
                .lock()
                .map_err(|_| skip_text(RunSkip::Disabled).to_string())?;
            let project = store
                .effective_project(slug)
                .ok()
                .flatten()
                .ok_or_else(|| skip_text(RunSkip::UnknownProject).to_string())?;
            let cfg = crate::commands::doppel::config_for_project(&store, slug);
            let sessions = store
                .read_sessions()
                .map(|s| s.sessions)
                .unwrap_or_default();
            Ok::<_, String>((cfg, project, sessions))
        })?;
        if !cfg.enabled {
            return Err(skip_text(RunSkip::Disabled).to_string());
        }
        let harness = env
            .harness(&cfg, project.agent_defaults.default)
            .ok_or_else(|| skip_text(RunSkip::NoHarness).to_string())?;
        let model = cfg
            .model_for(harness)
            .cloned()
            .or_else(|| default_observer_model(harness));
        let ledger = self.ledger(slug);
        let offset_min = watch::local_utc_offset() / 60;
        let root = project.root_path.clone();
        let root_str = root.to_string_lossy();
        let active: Vec<ActiveSession> = sessions
            .iter()
            .filter(|s| s.project_slug.as_deref() == Some(slug) && s.kind != AgentKind::Shell)
            .map(active_session)
            .collect();
        let git = git_facts(&root);
        let texts = TextsFor::new(&ledger, &project_texts(&root, &cfg));
        let situation = ledger
            .situation
            .prompt_lines(ledger.work_state(now), now, offset_min);
        let sights =
            crate::commands::doppel::understanding::sights_of(self, slug, &cfg, &ledger, now);
        let understanding = understanding_lines(&ledger, &sights);
        let owed = verify::owed(&self.store, slug, true, now);
        let held = held_back(&ledger);
        // What learned mutes hold back is outside text too.
        let outside = outside_input(&cfg, &ledger, std::iter::empty()) || !held.is_empty();
        // What doppel does on its own here, stage by stage, and why not
        // where it does not: the decisions its automatic steps read now
        // (`policy::now`), so "what do you handle?" cannot claim more.
        let allowed = env
            .with_state(|state| crate::commands::doppel::policy::now(state, self, slug))
            .view()
            .lines();
        let on_its_own: Vec<&str> = allowed.iter().map(String::as_str).collect();
        let strong_left = runs_today(&ledger, true) < cfg.daily_strong_cap as usize;
        let base = ObserverContext {
            project_name: &project.name,
            project_root: &root_str,
            ledger: &ledger,
            sessions: &active,
            journal: &[],
            urgent_journal: &[],
            git: &git,
            max_open: cfg.max_open as usize,
            can_read_repo: harness_for(harness).is_some_and(|h| h.capabilities().reads_repo),
            global_instructions: &cfg.instructions,
            repo_instructions: &texts.instructions,
            thread: &[],
            may_research: cfg.research != Autonomy::Off && strong_left,
            may_fix: cfg.fix != Autonomy::Off,
            on_its_own: &on_its_own,
            now_ms: now,
            playbook: &texts.playbook,
            texts_approved: true,
            selection: None,
            situation: &situation,
            understanding: &understanding,
            follows: raum_core::doppel::prompt::Follows {
                unjudged: &[],
                owed: &owed,
                checks: &[],
            },
            cfg: Some(&cfg),
        };
        let (context, effects) = {
            let _io = self.inner.io.lock();
            (
                gather_context(&self.store, slug, message),
                self.store.effects_for(slug, message.seq),
            )
        };
        let recorded = if ingest_failed {
            vec![INGEST_FAILED.to_string()]
        } else {
            let title_of = |id: &str| {
                ledger
                    .items
                    .iter()
                    .find(|i| i.id == id)
                    .map(|i| i.title.clone())
            };
            recorded_lines(&effects, &project.name, title_of, offset_min)
        };
        let mut prompt = build_chat_prompt(&base, &context, message.scope, &recorded, &held);
        if let Some(detail) =
            super::super::workflow::reply_directive(self.store(), slug, &cfg, &ledger, now)
        {
            prompt.push('\n');
            prompt.push_str(detail);
        }
        let scratch = self.run_dir(slug);
        let spec = headless_spec(
            harness,
            HeadlessMode::Triage {
                schema: &chat_schema(),
            },
            model.as_ref(),
            &chat_system_prompt(),
            &prompt,
            &root,
            &scratch,
        )
        .ok_or_else(|| skip_text(RunSkip::NoHarness).to_string())?;
        let prep = ReplyPrep {
            harness,
            model: spec.model.clone(),
            run_id: new_run_id(now),
            observe_auto: runs_on_its_own(
                cfg.observe,
                outside,
                false,
                ledger.understanding.ready(),
            ),
            outside_input: outside,
            nothing_recorded: effects.is_empty() && !ingest_failed,
        };
        Ok((
            Job {
                harness,
                spec,
                scratch,
            },
            prep,
        ))
    }

    /// Keep what the answer may do (`know`, `probe`), apply it, record the
    /// run and post the answer, which finishes the message.
    fn finish_reply<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        message: &ThreadMessage,
        ran: Result<(ReplyPrep, RunOut), String>,
    ) {
        let now = now_ms();
        let answer = |role: ThreadRole, text: String, run_id: Option<String>| ThreadMessage {
            at_ms: now,
            role,
            text,
            reply_to: Some(message.seq),
            reply_certainty: Some(ReplyCertainty::Explicit),
            run_id,
            ..ThreadMessage::default()
        };
        let failed = |e: &str, run_id: Option<String>| {
            answer(
                ThreadRole::Event,
                format!(
                    "I could not answer just now ({}). Nothing was lost; ask again.",
                    short_reason(e)
                ),
                run_id,
            )
        };
        let row = match ran {
            Err(e) => failed(&e, None),
            Ok((prep, out)) => {
                let mut record = RunRecord {
                    at_ms: now,
                    kind: Some(ActivityKind::Answering),
                    manual: true,
                    harness: Some(prep.harness),
                    model: prep.model.clone(),
                    cost_usd: out.usage.cost_usd,
                    estimated_cost_usd: out.usage.estimate(
                        prep.harness,
                        &prep.model,
                        &env.with_state(super::run_prices),
                    ),
                    input_tokens: out.usage.input_tokens + out.usage.cached_tokens,
                    output_tokens: out.usage.output_tokens,
                    duration_ms: out.ms,
                    id: prep.run_id.clone(),
                    ..RunRecord::default()
                };
                match out.ops {
                    Err(e) => {
                        record.outcome = RunOutcome::Failed;
                        record.error = Some(e.clone());
                        self.mutate(slug, |ledger, _| {
                            ledger.record_run(record);
                            true
                        });
                        failed(&e, Some(prep.run_id))
                    }
                    Ok(mut ops) => {
                        retain_ops(&mut ops, &CHAT_OPS);
                        let reply = ops
                            .reply
                            .take()
                            .map(|r| r.trim().to_string())
                            .filter(|r| !r.is_empty());
                        let limits = LedgerLimits {
                            observe_auto: prep.observe_auto,
                            outside_input: prep.outside_input,
                            // A log read the developer asked for becomes a
                            // log target proposal (plan 60 §3.5).
                            log_targets: LogTargetRoute::Chat,
                            ..LedgerLimits::default()
                        };
                        self.mutate(slug, |ledger, now| {
                            let report = ledger.apply_ops(&ops, limits, now);
                            record.outcome = if report.changed() {
                                RunOutcome::Changed
                            } else {
                                RunOutcome::Nothing
                            };
                            ledger.record_run(record);
                            true
                        });
                        match reply {
                            Some(text) => answer(ThreadRole::Doppel, text, Some(prep.run_id)),
                            None => answer(
                                ThreadRole::Event,
                                if prep.nothing_recorded {
                                    effects::NO_ANSWER.to_string()
                                } else {
                                    NO_WORDS.to_string()
                                },
                                Some(prep.run_id),
                            ),
                        }
                    }
                }
            }
        };
        let posted = {
            let _io = self.inner.io.lock();
            self.store.append_reply(slug, row, message.seq)
        };
        if let Err(e) = posted {
            warn!(project = slug, error = %e, "doppel: an answer could not be saved");
        }
        env.changed(slug);
    }
}

/// Confirm, Undo, paging, Send again and resuming at start (plan 50, P5.6).
impl DoppelService {
    /// The developer answered one of doppel's questions in the chat.
    pub async fn effect_confirm<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        id: u64,
        choice: Choice,
    ) -> Result<EffectView, String> {
        self.confirm(&AppEnv { app: app.clone() }, slug, id, choice)
            .await
    }

    /// The developer chose Undo in a message's ⋯ menu.
    pub fn effect_undo<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        id: u64,
    ) -> Result<EffectView, String> {
        self.undo_effect(&AppEnv { app: app.clone() }, slug, id)
    }

    /// Messages before `before_seq`, at most `limit` (capped at
    /// [`PAGE_MAX`]).
    pub fn thread_page<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        before_seq: u64,
        limit: usize,
    ) -> ThreadPage {
        self.page(&AppEnv { app: app.clone() }, slug, before_seq, limit)
    }

    /// Send again: a message doppel could not read is read once more.
    pub fn send_again<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        seq: u64,
    ) -> Result<(), String> {
        let env = AppEnv { app: app.clone() };
        self.clear_for_send_again(&env, slug, seq)?;
        self.spawn_turn(env, slug, seq);
        Ok(())
    }

    /// At start, before any turn: finish the config writes a restart cut
    /// short, then the developer's messages it cut short. Those sent within
    /// the last hour are returned, to be worked on from where they stopped;
    /// an older one still waiting to be read fails (Send again), and an
    /// older one waiting for its answer is told it was not answered.
    pub(super) fn on_start<E: ChatEnv>(&self, env: &E, now: u64) -> Vec<(String, u64)> {
        for slug in env.with_state(|s| self.reconcile_pending_writes(&s.config_store)) {
            env.changed(&slug);
        }
        let unfinished = {
            let _io = self.inner.io.lock();
            self.store.unfinished_messages_all()
        };
        let mut resume = Vec::new();
        for (slug, message) in unfinished {
            if now.saturating_sub(message.at_ms) < RESUME_WITHIN_MS {
                resume.push((slug, message.seq));
                continue;
            }
            let io = self.inner.io.lock();
            let done = if message.ingest == Some(IngestState::Answering) {
                let event = ThreadMessage {
                    at_ms: now,
                    role: ThreadRole::Event,
                    text: NOT_ANSWERED.to_string(),
                    reply_to: Some(message.seq),
                    reply_certainty: Some(ReplyCertainty::Explicit),
                    ..ThreadMessage::default()
                };
                self.store
                    .append_reply(&slug, event, message.seq)
                    .map(|_| ())
            } else {
                self.store
                    .set_ingest(&slug, message.seq, IngestState::Failed)
            };
            drop(io);
            match done {
                Ok(()) => env.changed(&slug),
                Err(e) => {
                    warn!(project = slug, error = %e, "doppel: an old message could not be closed");
                }
            }
        }
        resume
    }

    /// The effect stored in row `id`, read under the io lock.
    fn stored_effect(&self, slug: &str, id: u64) -> Option<MessageEffect> {
        let _io = self.inner.io.lock();
        self.store.effect_by_id(slug, id)
    }

    /// `effects` as the UI shows them, worded for `slug`.
    pub(super) fn effect_views(
        &self,
        config: &Mutex<ConfigStore>,
        slug: &str,
        ledger: &Ledger,
        effects: &[MessageEffect],
    ) -> Vec<EffectView> {
        let name = project_name(config, slug);
        let offset_min = watch::local_utc_offset() / 60;
        let title_of = |id: &str| {
            ledger
                .items
                .iter()
                .find(|i| i.id == id)
                .map(|i| i.title.clone())
        };
        effects
            .iter()
            .map(|e| effects::view(e, &name, title_of, offset_min))
            .collect()
    }

    /// The effects of the messages in `thread` (what the chat shows), and of
    /// any row of it that reports one.
    pub(crate) fn effects_shown(
        &self,
        config: &Mutex<ConfigStore>,
        slug: &str,
        ledger: &Ledger,
        thread: &[ThreadMessage],
    ) -> Vec<EffectView> {
        let Some(oldest) = thread.first() else {
            return Vec::new();
        };
        let stored = {
            let _io = self.inner.io.lock();
            self.store.effects_from(slug, oldest.seq)
        };
        self.effect_views(config, slug, ledger, &stored)
    }

    /// The effect in row `id` as the UI shows it.
    fn effect_view<E: ChatEnv>(&self, env: &E, slug: &str, id: u64) -> Result<EffectView, String> {
        let effect = self
            .stored_effect(slug, id)
            .ok_or_else(|| NOT_STORED.to_string())?;
        let ledger = self.ledger(slug);
        env.with_state(|s| {
            self.effect_views(
                &s.config_store,
                slug,
                &ledger,
                std::slice::from_ref(&effect),
            )
        })
        .pop()
        .ok_or_else(|| NOT_STORED.to_string())
    }

    /// Answer an effect's question. Only one still waiting is answered, and
    /// only with an answer it offers. Accepting applies it as the
    /// developer's click; a start is committed before it starts, so a crash
    /// can lose a start but never run one twice, and a start that does not
    /// happen marks the effect failed.
    pub(super) async fn confirm<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        id: u64,
        choice: Choice,
    ) -> Result<EffectView, String> {
        let answered = {
            let (svc, env, slug) = (self.clone(), env.clone(), slug.to_string());
            tauri::async_runtime::spawn_blocking(move || svc.answer_effect(&env, &slug, id, choice))
                .await
                .unwrap_or_else(|e| Err(e.to_string()))?
        };
        self.start_committed(env, slug, std::slice::from_ref(&answered))
            .await;
        self.effect_view(env, slug, id)
    }

    /// Start what a committed turn or answer asked for ([`Effect::after_commit`]):
    /// a start, work in several projects, dependency updates. Each one that
    /// does not happen is marked failed with the reason.
    pub(super) async fn start_committed<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        effects: &[MessageEffect],
    ) {
        for e in effects {
            if e.state != EffectState::Applied || !e.effect.after_commit() {
                continue;
            }
            if let Err(why) = env.start(self, slug, e).await {
                warn!(project = slug, error = %why, "doppel: work the developer asked for did not start");
                self.start_failed(slug, e, &why);
                env.changed(slug);
            }
        }
    }

    /// [`Self::confirm`] up to the start: under the io lock the effect is
    /// read again, the ledger loaded and the effect applied, and both are
    /// written in one transaction; the config write it owes follows.
    fn answer_effect<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        id: u64,
        choice: Choice,
    ) -> Result<MessageEffect, String> {
        let now = now_ms();
        let name = env.with_state(|s| project_name(&s.config_store, slug));
        let mut effect = self
            .stored_effect(slug, id)
            .ok_or_else(|| NOT_STORED.to_string())?;
        if effect.state != EffectState::Awaiting {
            return Err(ALREADY_ANSWERED.to_string());
        }
        if !effects::choices(&effect, &name)
            .iter()
            .any(|c| c.choice == choice)
        {
            return Err(NOT_OFFERED.to_string());
        }
        if choice == Choice::AcceptAll
            && let Effect::Instruction { scope, .. } | Effect::Unrule { scope, .. } =
                &mut effect.effect
        {
            *scope = MessageScope::All;
        }
        if choice == Choice::Decline {
            effect.state = EffectState::Declined;
        } else if writes_config(&effect.effect) {
            // What it owes the config files; written after the commit.
            effect.state = EffectState::Applied;
            env.with_state(|s| {
                owe_config(
                    &s.config_store,
                    slug,
                    &name,
                    std::slice::from_mut(&mut effect),
                );
            });
        }
        effect.updated_at_ms = now;
        let message = self
            .thread_message(slug, effect.message_seq)
            .unwrap_or_else(|| ThreadMessage {
                seq: effect.message_seq,
                role: ThreadRole::User,
                ..ThreadMessage::default()
            });
        let offset_min = watch::local_utc_offset() / 60;
        // Read before the io lock, as every config read is.
        let delegated = matches!(effect.effect, Effect::Outcome { .. });
        let root = delegated.then(|| outcome_root(env, slug)).flatten();
        let written = {
            let _io = self.inner.io.lock();
            match self.store.effect_by_id(slug, id) {
                Some(stored) if stored.state == EffectState::Awaiting => {}
                Some(_) => return Err(ALREADY_ANSWERED.to_string()),
                None => return Err(NOT_STORED.to_string()),
            }
            let mut ledger = self.store.load_ledger(slug);
            let before = ledger.clone();
            ledger.tick(now);
            if choice != Choice::Decline {
                // Their click on exactly the proposed terms: taken on under
                // the lock, so a second click finds it answered.
                if delegated {
                    let author = MessageAuthor::Confirmed;
                    self.take_on(&mut effect, slug, root.as_deref(), author, now);
                }
                let ctx = ApplyCtx {
                    message: &message,
                    clicked: true,
                    offset_min,
                };
                effects::apply(&mut effect, &mut ledger, &ctx, now);
                if effect.state == EffectState::Awaiting {
                    return Err(NOT_OFFERED.to_string());
                }
                // Asking for an investigation is the developer's own
                // click, as on the card: trust counts it.
                if let (
                    EffectState::Applied,
                    Effect::Start {
                        item_id,
                        mode: EscalationMode::Research,
                    },
                ) = (effect.state, &effect.effect)
                    && let Some(item) = ledger.item_mut(item_id)
                {
                    item.research_requested = true;
                }
            }
            ledger.stamp_closures();
            let learned = ledger.learn(now);
            let unlearned = ledger.unlearn(now);
            let changed = ledger != before;
            self.store
                .commit_effect(slug, changed.then_some(&ledger), &effect)
                .map_err(|e| e.to_string())?;
            self.announce(slug, &learned, &unlearned, now);
            effect
        };
        env.changed(slug);
        if written.pending_write {
            env.with_state(|s| self.settle_owed(&s.config_store, slug, &written, false));
            env.changed(slug);
        }
        Ok(written)
    }

    /// A start the developer accepted did not happen: its effect fails with
    /// the reason, while it still says it started.
    pub(super) fn start_failed(&self, slug: &str, effect: &MessageEffect, why: &str) {
        let _io = self.inner.io.lock();
        let Some(mut stored) = self.store.effect_by_id(slug, effect.id) else {
            return;
        };
        if stored.state != EffectState::Applied {
            return;
        }
        stored.state = EffectState::Failed;
        stored.note = Some(why.to_string());
        stored.updated_at_ms = now_ms();
        if let Err(e) = self.store.commit_effect(slug, None, &stored) {
            warn!(project = slug, error = %e, "doppel: a failed start could not be saved");
        }
    }

    /// Undo an applied effect: what it changed is put back only while it is
    /// still what the effect left there, the ledger and the effect in one
    /// transaction. A config-side effect then writes its places back, each
    /// only while it still holds what the effect wrote: taking a permission
    /// back is undone only where the developer had granted it.
    pub(super) fn undo_effect<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        id: u64,
    ) -> Result<EffectView, String> {
        let now = now_ms();
        let undone = {
            let _io = self.inner.io.lock();
            let mut effect = self
                .store
                .effect_by_id(slug, id)
                .ok_or_else(|| NOT_STORED.to_string())?;
            let mut ledger = self.store.load_ledger(slug);
            let before = ledger.clone();
            ledger.tick(now);
            effects::undo(&mut effect, &mut ledger, now)?;
            ledger.stamp_closures();
            let learned = ledger.learn(now);
            let unlearned = ledger.unlearn(now);
            let changed = ledger != before;
            self.store
                .commit_effect(slug, changed.then_some(&ledger), &effect)
                .map_err(|e| e.to_string())?;
            self.announce(slug, &learned, &unlearned, now);
            effect
        };
        env.changed(slug);
        if undone.pending_write {
            env.with_state(|s| self.settle_owed(&s.config_store, slug, &undone, false));
            env.changed(slug);
        }
        self.effect_view(env, slug, id)
    }

    /// Up to `limit` messages before `before_seq`, oldest first, with the
    /// effects they show.
    pub(super) fn page<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        before_seq: u64,
        limit: usize,
    ) -> ThreadPage {
        let limit = limit.clamp(1, PAGE_MAX);
        let (mut messages, stored) = {
            let _io = self.inner.io.lock();
            let messages = self.store.read_thread_before(slug, before_seq, limit + 1);
            let from = messages
                .get(messages.len().saturating_sub(limit))
                .map(|m| m.seq);
            let stored = from.map_or_else(Vec::new, |from| self.store.effects_from(slug, from));
            (messages, stored)
        };
        let at_start = messages.len() <= limit;
        if !at_start {
            messages.remove(0);
        }
        let seqs: HashSet<u64> = messages.iter().map(|m| m.seq).collect();
        let shown: Vec<MessageEffect> = stored
            .into_iter()
            .filter(|e| {
                seqs.contains(&e.message_seq) || e.receipt_seq.is_some_and(|r| seqs.contains(&r))
            })
            .collect();
        let ledger = self.ledger(slug);
        let effects = env.with_state(|s| self.effect_views(&s.config_store, slug, &ledger, &shown));
        ThreadPage {
            messages,
            effects,
            at_start,
        }
    }

    /// Ready message `seq` to be read again: only one that failed, whose
    /// effects (if any) all failed, so nothing it describes was saved.
    pub(super) fn clear_for_send_again<E: ChatEnv>(
        &self,
        env: &E,
        slug: &str,
        seq: u64,
    ) -> Result<(), String> {
        let cleared = {
            let _io = self.inner.io.lock();
            self.store.clear_failed_message(slug, seq)
        }
        .map_err(|e| e.to_string())?;
        if !cleared {
            return Err(NOT_FAILED.to_string());
        }
        env.changed(slug);
        Ok(())
    }
}

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;
