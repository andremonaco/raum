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

use std::future::Future;

use raum_core::doppel::chat_prompt::{
    CHAT_OPS, CHAT_SYSTEM_PROMPT, INGEST_SYSTEM_PROMPT, IngestInput, build_chat_prompt,
    build_ingest_prompt, chat_schema, ingest_focus, ingest_schema, offered_commitments,
    recorded_lines, today_line, watch_choices,
};
use raum_core::doppel::context::gather_context;
use raum_core::doppel::effects::{
    ApplyCtx, IngestFacts, apply_all, effects_from_ingest, looks_pasted, question_text,
    receipt_lines, writes_config,
};
use raum_core::doppel::prompt::held_back;
use raum_core::doppel::{DoppelItem, DutyFilter, IngestState, Rule, Situation};
use serde::Deserialize;

use super::{
    ActiveSession, ActivityGuard, ActivityKind, AgentKind, AppHandle, AppHandleState, Arc,
    Autonomy, Capability, ConfigStore, DoppelConfig, DoppelOps, DoppelService, Duration, Effect,
    EffectState, HeadlessMode, HeadlessOutput, Instant, Job, JournalEntry, JournalKind, Ledger,
    LedgerLimits, Manager, MessageEffect, MessageScope, Mutex, ObserverContext, RUN_TIMEOUT,
    ReceiptRow, Refusal, ReplyCertainty, RunOutcome, RunRecord, RunSkip, RunUsage, Runtime,
    Serialize, ThreadMessage, ThreadRole, TurnFailed, TurnWrite, TurnWritten, active_session,
    ask_changes, autonomy_label, default_observer_model, effects, emit_changed, git_facts,
    harness_for, headless_spec, instruction_present, new_run_id, now_ms, read_playbook,
    redact_text, resolve_observer_harness, runs_on_its_own, runs_today, set_global_rule,
    short_reason, skip_text, understanding_lines, unrule_target_present, verify, warn, watch,
};

/// The most an ingestion run may take.
pub(super) const INGEST_TIMEOUT: Duration = Duration::from_secs(60);
/// What the answering run is told was recorded when the ingestion failed.
const INGEST_FAILED: &str = "nothing; that step failed";
/// Said when the answering run had nothing to say about a message that
/// did change something.
const NO_WORDS: &str = "doppel had no answer to this.";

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

/// How far an ingestion got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ingested {
    /// Committed (now or before): read the message's state again.
    Committed,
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

/// Whether a run is shown text written outside the team: the committed
/// instructions, a `DOPPEL.md`, a report from a watch the developer did not
/// vouch for (`shown`), or a live card raised from such text.
pub(super) fn outside_input<'a>(
    cfg: &DoppelConfig,
    playbook: &str,
    ledger: &Ledger,
    mut shown: impl Iterator<Item = &'a JournalEntry>,
) -> bool {
    !cfg.repo_instructions.is_empty()
        || !playbook.trim().is_empty()
        || shown.any(|e| {
            e.kind == JournalKind::Fact
                && raum_core::doppel::sources::outside_written(&e.session, cfg)
        })
        || ledger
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
                        Ingested::Committed => {}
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
        let about = answered
            .as_ref()
            .filter(|_| message.reply_certainty == Some(ReplyCertainty::Explicit))
            .and_then(|a| a.duty_id.clone())
            .and_then(|id| {
                self.store
                    .duties(slug, DutyFilter::All)
                    .into_iter()
                    .find(|d| d.id == id)
            })
            .map(|d| d.subject);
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
            project_name: &prep.project_name,
            pasted: prep.pasted,
            certainty: message.reply_certainty,
            answered_card: prep.card.as_ref(),
            answered_outside: prep.answered_outside,
            rules: &prep.rules,
            watch_ok: &watch_ok,
            situation: &prep.situation,
            offset_min: prep.offset_min,
            about: prep.about.clone(),
        };
        let result = effects_from_ingest(&ops, &facts, now);
        let mut effects = result.effects;
        env.with_state(|state| {
            owe_config(&state.config_store, slug, &prep.project_name, &mut effects);
        });
        let state = if result.wants_reply || effects.is_empty() {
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
                Ingested::Committed
            }
            Ok(TurnWritten::Already) => Ingested::Committed,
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
            Ok(TurnWritten::Already) => Ingested::Committed,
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
        let playbook = read_playbook(&root);
        let situation = ledger
            .situation
            .prompt_lines(ledger.work_state(now), now, offset_min);
        let understanding = understanding_lines(&ledger, now);
        let owed = verify::owed(&self.store, slug, true, now);
        let held = held_back(&ledger);
        // What learned mutes hold back is outside text too.
        let outside =
            outside_input(&cfg, &playbook, &ledger, std::iter::empty()) || !held.is_empty();
        let on_its_own: Vec<&str> = Capability::ALL
            .into_iter()
            .filter(|c| c.of(&cfg) == Autonomy::Auto)
            .map(Capability::key)
            .collect();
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
            repo_instructions: &cfg.repo_instructions,
            thread: &[],
            may_research: cfg.research != Autonomy::Off && strong_left,
            may_fix: cfg.fix != Autonomy::Off,
            on_its_own: &on_its_own,
            now_ms: now,
            playbook: &playbook,
            selection: None,
            situation: &situation,
            understanding: &understanding,
            follows: raum_core::doppel::prompt::Follows {
                unjudged: &[],
                owed: &owed,
            },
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
        let prompt = build_chat_prompt(&base, &context, message.scope, &recorded, &held);
        let scratch = self.run_dir(slug);
        let spec = headless_spec(
            harness,
            HeadlessMode::Triage {
                schema: &chat_schema(),
            },
            model.as_ref(),
            CHAT_SYSTEM_PROMPT,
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

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;
