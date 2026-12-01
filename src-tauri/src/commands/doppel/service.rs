//! Doppel's scheduling: journal what sessions do, poll the watches on a
//! heartbeat, decide when the triage model looks, run it headless, fold its
//! answer into the ledger and thread, and dispatch stronger agents.
//!
//! Triage only ever runs at a **boundary** — a session finished a turn and
//! the project then stayed quiet, a heartbeat found something new, or the
//! user wrote to Doppel — never mid-turn, and never when nothing happened
//! since its last look. Headless runs are plain child processes with a hard
//! timeout, deliberately *not* tmux sessions: every tmux session on the raum
//! socket must be user-visible. Anything that changes code runs as an
//! ordinary background harness session in its own worktree, a chip in the
//! dock (see [`super::dispatch`]).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use raum_core::agent::{AgentKind, AgentState};
use raum_core::agent_state::{AgentStateChanged, PromptUpdated};
use raum_core::config::{Autonomy, DependabotMerge, DoppelConfig, TrackedSession};
use raum_core::doppel::deps::{
    Dep, Ecosystem, RankedDep, ScoutState, due_for_scouting, parse_bun_lock, parse_cargo_lock,
    parse_cargo_toml, parse_go_mod, parse_package_json, parse_package_lock, parse_pyproject,
    parse_requirements, resolve,
};
use raum_core::doppel::harness::{HARNESSES, ModelTier, harness_for};
use raum_core::doppel::headless::SCRUBBED_ENV;
use raum_core::doppel::knowledge::{INFRA_FILES, ops_commands, output_digest};
use raum_core::doppel::{
    ActiveSession, DoppelOps, DoppelStore, EscalationMode, HeadlessMode, HeadlessOutput,
    HeadlessSpec, ItemStatus, JournalEntry, JournalKind, Ledger, LedgerLimits, ObserverContext,
    RESEARCH_SYSTEM_PROMPT, RunOutcome, RunRecord, RunUsage, SYSTEM_PROMPT, ThreadMessage,
    ThreadRole, WATCH_DEPENDABOT_PRS, WATCH_IDEAS, WATCH_SESSIONS, build_ideas_prompt,
    build_prompt, build_research_prompt, default_observer_model, headless_spec, ops_schema,
    parse_research,
};
use raum_core::doppel::{NEVER_AUTO_MUTED, WATCH_ISSUES, plan_utilization};
use raum_core::doppel::{
    Probe, WATCH_OPERATIONS, build_reflect_prompt, build_study_prompt, validate_probe,
};
use raum_core::doppel::{
    SCOUT_SYSTEM_PROMPT, Tempo, WATCH_DEPENDENCIES, budget_share, build_scout_prompt,
};
use raum_core::paths;
use raum_core::review::transcript::{project_shell_commands, read_last_assistant_message};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::io::AsyncWriteExt;
use tokio::sync::broadcast;
use tracing::{debug, info, warn};

use super::watch;
use crate::commands::github::gh;
use crate::state::AppHandleState;

/// Hard ceiling on one triage run. A cheap model that has not answered a
/// few-thousand-token prompt in three minutes is not going to.
const RUN_TIMEOUT: Duration = Duration::from_secs(180);
/// Ceiling on one stronger-agent investigation.
const RESEARCH_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How often the heartbeat loop checks which projects are due.
const HEARTBEAT_TICK: Duration = Duration::from_secs(60);
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// Doppel re-studies a project this often.
const STUDY_EVERY_MS: u64 = 7 * DAY_MS;
/// Newest session transcripts a study reads.
const STUDY_TRANSCRIPTS: usize = 40;
/// Distinct operations commands a study is shown.
const STUDY_COMMANDS: usize = 40;
/// Heartbeats running at the same time, across projects.
const MAX_PARALLEL_BEATS: usize = 3;
/// A plan-utilization reading older than this is no longer acted on.
/// What the user wrote to Doppel stays in front of background looks this
/// long, and at most this many messages of it.
const SAID_FRESH_MS: u64 = 14 * DAY_MS;
const SAID_SHOWN: usize = 6;
/// Urgent watch reports a look is shown ahead of their turn in a backlog.
const URGENT_AHEAD: usize = 8;
/// How much of what the developer wrote — to Doppel, and to their agents —
/// a reflection is shown.
const REFLECT_SAID: usize = 20;
const REFLECT_PROMPTS: usize = 40;
const PLAN_USE_FRESH: Duration = Duration::from_secs(45 * 60);
/// A study that could not be recorded is not retried sooner than this.
const STUDY_RETRY: Duration = Duration::from_secs(6 * 60 * 60);
/// Fixes Doppel may start on its own per project per day.
const MAX_AUTO_FIXES_PER_DAY: usize = 2;
/// Ceiling on one online research scout.
const SCOUT_TIMEOUT: Duration = Duration::from_secs(4 * 60);
/// Closing-message tail journalled per finished turn.
const FINAL_MESSAGE_CHARS: usize = 1500;
const GIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Dependabot PRs merged per heartbeat, at most.
const MAX_MERGES_PER_BEAT: usize = 3;
/// Thread messages handed to the triage model.
const THREAD_CONTEXT: usize = 12;

pub const DOPPEL_CHANGED_EVENT: &str = "doppel-changed";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DoppelChanged<'a> {
    project_slug: &'a str,
}

/// Why a run did not start. Returned to the IPC callers so the UI can say so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunSkip {
    Disabled,
    Paused,
    AlreadyRunning,
    NothingNew,
    DailyCap,
    NoHarness,
    UnknownProject,
    /// The user's plan is close to its limit; Doppel's routine work waits.
    PlanNearlyUsed,
}

/// What made triage look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// A finished turn or a heartbeat. Every gate applies.
    Background,
    /// "Look now". Bypasses pause, nothing-new, spacing and the daily cap.
    Manual,
    /// The user wrote to Doppel. Like `Manual`, and Doppel must reply.
    Chat,
}

/// What a stronger agent is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Research {
    Item(String),
    /// The slow "how could this project be better" look.
    Ideas,
}

#[derive(Debug, Default)]
struct Inner {
    /// Serialises every ledger / journal / thread read-modify-write.
    io: Mutex<()>,
    /// Debounce generation per project: only the latest scheduled look runs.
    generation: Mutex<HashMap<String, u64>>,
    running: Mutex<HashSet<String>>,
    /// `(project, item id)` — `""` as item id for the ideas look.
    researching: Mutex<HashSet<(String, String)>>,
    last_run_at: Mutex<HashMap<String, Instant>>,
    study_attempts: Mutex<HashMap<String, Instant>>,
    /// Projects whose heartbeat is running right now.
    beating: Mutex<HashSet<String>>,
    /// The latest plan utilization a harness reported, and when.
    plan_use: Mutex<Option<(AgentKind, f64, Instant)>>,
}

/// Managed with `app.manage(..)`; cheap to clone.
#[derive(Debug, Clone)]
pub struct DoppelService {
    store: DoppelStore,
    inner: Arc<Inner>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl DoppelService {
    pub fn new() -> Self {
        Self {
            store: DoppelStore::new(paths::doppel_dir()),
            inner: Arc::new(Inner::default()),
        }
    }

    #[cfg(test)]
    pub fn with_root(root: &Path) -> Self {
        Self {
            store: DoppelStore::new(root),
            inner: Arc::new(Inner::default()),
        }
    }

    pub fn is_running(&self, slug: &str) -> bool {
        self.inner.running.lock().is_ok_and(|r| r.contains(slug))
    }

    /// Item ids a stronger agent is investigating right now (`""` = ideas).
    pub fn researching(&self, slug: &str) -> Vec<String> {
        self.inner.researching.lock().map_or_else(
            |_| Vec::new(),
            |r| {
                r.iter()
                    .filter(|(s, _)| s == slug)
                    .map(|(_, id)| id.clone())
                    .collect()
            },
        )
    }

    /// Current ledger with time-driven housekeeping applied (not persisted —
    /// the next mutation writes it).
    pub fn ledger(&self, slug: &str) -> Ledger {
        let _io = self.inner.io.lock();
        let mut ledger = self.store.load_ledger(slug);
        ledger.tick(now_ms());
        ledger
    }

    pub fn thread(&self, slug: &str, limit: usize) -> Vec<ThreadMessage> {
        let _io = self.inner.io.lock();
        self.store.read_thread(slug, limit)
    }

    /// Load → tick → `f` → learn → save when anything changed. Returns
    /// whether the ledger changed.
    ///
    /// Learning runs on every mutation: the permanent memory is brought up
    /// to date and, when a category's reports keep going unanswered, Doppel
    /// writes itself a standing instruction — and says so in the thread.
    pub fn mutate(&self, slug: &str, f: impl FnOnce(&mut Ledger, u64) -> bool) -> bool {
        let _io = self.inner.io.lock();
        let now = now_ms();
        let mut ledger = self.store.load_ledger(slug);
        let ticked = ledger.tick(now);
        let memory_before = ledger.memory.clone();
        let mut changed = f(&mut ledger, now) || ticked;
        changed |= ledger.stamp_closures();
        let learned = ledger.learn(now);
        changed |= !learned.is_empty() || ledger.memory != memory_before;
        if changed {
            if let Err(e) = self.store.save_ledger(slug, &ledger) {
                warn!(error = %e, project = slug, "doppel: ledger save failed");
            }
        }
        for rule in learned {
            info!(project = slug, rule = %rule.text, "doppel: learned to stop raising a category");
            let message = ThreadMessage {
                at_ms: now,
                role: ThreadRole::Doppel,
                text: format!(
                    "{} I'll leave that alone from now on. Remove the instruction under \
                     \"Standing instructions\" if you want it back.",
                    rule.text
                ),
                ..ThreadMessage::default()
            };
            if let Err(e) = self.store.append_thread(slug, message) {
                warn!(error = %e, project = slug, "doppel: thread append failed");
            }
        }
        changed
    }

    fn append_journal(&self, slug: &str, entry: JournalEntry) {
        let _io = self.inner.io.lock();
        if let Err(e) = self.store.append_journal(slug, entry) {
            warn!(error = %e, project = slug, "doppel: journal append failed");
        }
    }

    /// Post one line into the project's thread.
    pub fn post(&self, slug: &str, role: ThreadRole, text: &str, item_id: Option<&str>) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let _io = self.inner.io.lock();
        let message = ThreadMessage {
            at_ms: now_ms(),
            role,
            text: text.to_string(),
            item_id: item_id.map(str::to_string),
            ..ThreadMessage::default()
        };
        if let Err(e) = self.store.append_thread(slug, message) {
            warn!(error = %e, project = slug, "doppel: thread append failed");
        }
    }

    /// Subscribe to the agent event bus and start the heartbeat. Called once
    /// from Tauri `setup`.
    pub fn start<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        mut states: broadcast::Receiver<AgentStateChanged>,
        mut prompts: broadcast::Receiver<PromptUpdated>,
    ) {
        let (svc, handle) = (self.clone(), app.clone());
        tauri::async_runtime::spawn(async move {
            loop {
                match prompts.recv().await {
                    Ok(update) => {
                        let (svc, handle) = (svc.clone(), handle.clone());
                        let _ = tauri::async_runtime::spawn_blocking(move || {
                            svc.on_prompt(&handle, &update);
                        })
                        .await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        warn!(dropped = n, "doppel: prompt bus lagged");
                    }
                }
            }
        });
        let (svc, handle) = (self.clone(), app.clone());
        tauri::async_runtime::spawn(async move {
            loop {
                match states.recv().await {
                    Ok(change) => {
                        if change.seeded
                            || !matches!(change.to, AgentState::Completed | AgentState::Errored)
                        {
                            continue;
                        }
                        let (svc, handle) = (svc.clone(), handle.clone());
                        let _ = tauri::async_runtime::spawn_blocking(move || {
                            svc.on_turn_end(&handle, &change);
                        })
                        .await;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        warn!(dropped = n, "doppel: state bus lagged");
                    }
                }
            }
        });
        let (svc, handle) = (self.clone(), app.clone());
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(HEARTBEAT_TICK).await;
                svc.heartbeat(&handle).await;
            }
        });
    }

    fn on_prompt<R: Runtime>(&self, app: &AppHandle<R>, update: &PromptUpdated) {
        let Some((cfg, session)) = enabled_session(app, update.session_id.as_str()) else {
            return;
        };
        let Some(slug) = session.project_slug.clone() else {
            return;
        };
        // The developer is working in this project again: a look that was
        // waiting for quiet waits for the next finished turn instead.
        if let Ok(mut map) = self.inner.generation.lock() {
            *map.entry(slug.clone()).or_insert(0) += 1;
        }
        // The claim marker binds a session to an item even when the
        // `sessions` watch is muted — that is bookkeeping, not flagging.
        let mut journal = true;
        let changed = self.mutate(&slug, |ledger, now| {
            journal = !ledger.is_muted(WATCH_SESSIONS) && !cfg.is_muted(WATCH_SESSIONS);
            ledger.activity.record_turn(now);
            ledger.note_prompt(&session.session_id, Some(update.harness), &update.text, now);
            // Activity always changed, so the ledger is always saved.
            true
        });
        if journal {
            self.append_journal(
                &slug,
                JournalEntry {
                    at_ms: update.submitted_at_ms,
                    kind: JournalKind::Prompt,
                    session: session.session_id.clone(),
                    harness: Some(update.harness),
                    worktree: session.worktree_id.clone(),
                    text: update.text.clone(),
                    ..JournalEntry::default()
                },
            );
        }
        if changed {
            emit_changed(app, &slug);
        }
    }

    fn on_turn_end<R: Runtime>(&self, app: &AppHandle<R>, change: &AgentStateChanged) {
        let Some((cfg, session)) = enabled_session(app, change.session_id.as_str()) else {
            return;
        };
        let Some(slug) = session.project_slug.clone() else {
            return;
        };
        let completed = change.to == AgentState::Completed;
        // A session started from Doppel is Doppel's spending: read what it
        // has used so far off its transcript and book it on the item.
        let dispatched = self
            .ledger(&slug)
            .items
            .iter()
            .any(|i| i.dispatched && i.claimed_by.as_deref() == Some(&session.session_id));
        let tokens = dispatched
            .then(|| session_tokens(app, &slug, &session))
            .flatten();
        let mut muted = false;
        let changed = self.mutate(&slug, |ledger, now| {
            muted = ledger.is_muted(WATCH_SESSIONS) || cfg.is_muted(WATCH_SESSIONS);
            ledger.activity.record_turn(now);
            let mut changed = true;
            if let Some(tokens) = tokens {
                for item in ledger.items.iter_mut().filter(|i| {
                    i.dispatched && i.claimed_by.as_deref() == Some(&session.session_id)
                }) {
                    changed |= item.dispatch_input_tokens != tokens.input
                        || item.dispatch_output_tokens != tokens.output;
                    item.dispatch_input_tokens = tokens.input;
                    item.dispatch_output_tokens = tokens.output;
                    item.dispatch_cost_micros = tokens.cost_micros;
                    item.dispatch_at_ms = now;
                }
            }
            (completed && ledger.note_session_completed(&session.session_id, now)) || changed
        });
        if changed {
            emit_changed(app, &slug);
        }
        if muted && !changed {
            return;
        }
        if !muted {
            let text = if completed {
                final_message(app, &slug, &session).unwrap_or_default()
            } else {
                String::new()
            };
            self.append_journal(
                &slug,
                JournalEntry {
                    at_ms: now_ms(),
                    kind: if completed {
                        JournalKind::Completed
                    } else {
                        JournalKind::Errored
                    },
                    session: session.session_id.clone(),
                    harness: Some(change.harness),
                    worktree: session.worktree_id.clone(),
                    text,
                    ..JournalEntry::default()
                },
            );
        }
        self.schedule(app, &slug, Duration::from_secs(u64::from(cfg.quiet_secs)));
    }

    /// Debounced look: each call supersedes the previous one for `slug`, so
    /// triage runs once the project has been quiet for `after`.
    fn schedule<R: Runtime>(&self, app: &AppHandle<R>, slug: &str, after: Duration) {
        let generation = {
            let Ok(mut map) = self.inner.generation.lock() else {
                return;
            };
            let g = map.entry(slug.to_string()).or_insert(0);
            *g += 1;
            *g
        };
        let (svc, handle, slug) = (self.clone(), app.clone(), slug.to_string());
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(after).await;
            let current = svc
                .inner
                .generation
                .lock()
                .ok()
                .and_then(|m| m.get(&slug).copied());
            if current != Some(generation) {
                return;
            }
            match svc.run(&handle, &slug, Trigger::Background).await {
                // Another run holds the project (a study, a chat turn): the
                // finished turn still deserves its look, a little later.
                Err(RunSkip::AlreadyRunning) => {
                    tokio::time::sleep(Duration::from_secs(45)).await;
                    if let Err(skip) = svc.run(&handle, &slug, Trigger::Background).await {
                        debug!(project = %slug, ?skip, "doppel: retried look skipped");
                    }
                }
                Err(skip) => debug!(project = %slug, ?skip, "doppel: scheduled look skipped"),
                Ok(()) => {}
            }
        });
    }

    /// One pass of the heartbeat loop: start a beat for every project that
    /// is due. Each project beats in its own task — its checks run in fresh
    /// harness processes and share nothing with the others — so a slow
    /// project (a long study, a hanging `gh`) never holds the rest back. At
    /// most [`MAX_PARALLEL_BEATS`] run at once; the others are picked up on
    /// the next tick.
    async fn heartbeat<R: Runtime>(&self, app: &AppHandle<R>) {
        let (svc, handle) = (self.clone(), app.clone());
        let due = tauri::async_runtime::spawn_blocking(move || svc.due_projects(&handle))
            .await
            .unwrap_or_default();
        for (slug, root, cfg) in due {
            let started = self.inner.beating.lock().is_ok_and(|mut beating| {
                beating.len() < MAX_PARALLEL_BEATS && beating.insert(slug.clone())
            });
            if !started {
                continue;
            }
            let (svc, handle) = (self.clone(), app.clone());
            tauri::async_runtime::spawn(async move {
                svc.beat(&handle, &slug, &root, &cfg).await;
                if let Ok(mut beating) = svc.inner.beating.lock() {
                    beating.remove(&slug);
                }
            });
        }
        self.routines_tick(app).await;
    }

    /// Fire the routines that came due: each becomes a report in its
    /// project's journal, and the project gets a look — which keeps to the
    /// look budget and the plan back-off like any other. Checked every
    /// tick, not on the (tempo-stretched) heartbeat, so "daily at 9" means 9.
    async fn routines_tick<R: Runtime>(&self, app: &AppHandle<R>) {
        let (svc, handle) = (self.clone(), app.clone());
        let fired = tauri::async_runtime::spawn_blocking(move || svc.fire_due_routines(&handle))
            .await
            .unwrap_or_default();
        for slug in fired {
            emit_changed(app, &slug);
            let (svc, handle) = (self.clone(), app.clone());
            tauri::async_runtime::spawn(async move {
                if let Err(skip) = svc.run(&handle, &slug, Trigger::Background).await {
                    debug!(project = %slug, ?skip, "doppel: routine look skipped");
                }
            });
        }
    }

    /// Journal every routine that is due. Returns the projects that got one.
    fn fire_due_routines<R: Runtime>(&self, app: &AppHandle<R>) -> Vec<String> {
        let state: tauri::State<'_, AppHandleState> = app.state();
        let projects: Vec<(String, DoppelConfig)> = {
            let Ok(store) = state.config_store.lock() else {
                return Vec::new();
            };
            store
                .list_project_slugs()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|slug| {
                    let project = store.read_project(&slug).ok().flatten()?;
                    if project.hidden || !project.root_path.is_dir() {
                        return None;
                    }
                    let cfg = super::config_for_project(&store, &slug);
                    (cfg.enabled && !cfg.paused && !cfg.routines.is_empty()).then_some((slug, cfg))
                })
                .collect()
        };
        if projects.is_empty() {
            return Vec::new();
        }
        let offset = watch::local_utc_offset();
        let now = now_ms();
        let mut fired = Vec::new();
        for (slug, mut cfg) in projects {
            let ledger = self.ledger(&slug);
            if ledger.paused {
                continue;
            }
            // A standing instruction can switch a routine off too.
            cfg.muted
                .extend(ledger.rules.iter().filter_map(|r| r.watch.clone()));
            let due = raum_core::doppel::sources::SourceState::update(
                &self.sources_path(&slug),
                |sources| sources.take_due_routines(&cfg, now, offset),
            );
            for routine in &due {
                info!(project = %slug, routine = %routine.id, "doppel: routine due");
                self.append_journal(
                    &slug,
                    JournalEntry {
                        at_ms: now,
                        kind: JournalKind::Fact,
                        session: routine.id.clone(),
                        // One occurrence per firing.
                        key: Some(format!("{}:{now}", routine.id)),
                        text: routine.report(),
                        ..JournalEntry::default()
                    },
                );
            }
            if !due.is_empty() {
                fired.push(slug);
            }
        }
        fired
    }

    /// A directory of its own for one headless run. Runs of one project
    /// overlap (a scout beside a look, two investigations), and a harness
    /// that answers through a file must never read another run's answer.
    /// Removed again by [`execute`].
    fn run_dir(&self, slug: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.store
            .project_dir(slug)
            .join(RUNS_DIR)
            .join(format!("{}-{n}", now_ms()))
    }

    /// The project's custom-source state: consent to committed sources,
    /// last runs, routine baselines.
    pub fn sources_path(&self, slug: &str) -> PathBuf {
        self.store
            .project_dir(slug)
            .join(raum_core::doppel::sources::SOURCES_FILE)
    }

    /// A heartbeat the user asked for. Waits out one already running for
    /// the project instead of running a second beside it — two at once
    /// would research and merge the same things twice.
    pub async fn beat_now<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        root: &Path,
        cfg: &DoppelConfig,
    ) {
        let claimed = self
            .inner
            .beating
            .lock()
            .is_ok_and(|mut beating| beating.insert(slug.to_string()));
        if !claimed {
            return;
        }
        self.beat(app, slug, root, cfg).await;
        if let Ok(mut beating) = self.inner.beating.lock() {
            beating.remove(slug);
        }
    }

    /// Run one headless job and take note of what it says about the
    /// user's plan.
    async fn exec(&self, job: &Job, timeout: Duration) -> Result<(String, Option<String>), String> {
        let out = execute(job, timeout).await;
        if let Ok((stdout, _)) = &out {
            self.note_plan_use(job.harness, stdout);
        }
        out
    }

    /// Remember what a harness run said about the user's plan.
    fn note_plan_use(&self, harness: AgentKind, stdout: &str) {
        if let Some(used) = plan_utilization(harness, stdout) {
            if let Ok(mut slot) = self.inner.plan_use.lock() {
                *slot = Some((harness, used, Instant::now()));
            }
        }
        // The same events are free readings for the usage readout.
        if let Some(contract) = harness_for(harness) {
            contract.record_plan_readings(stdout);
        }
    }

    /// Fraction of the user's plan on `harness` that is in use: what
    /// Doppel's own runs on it reported, or what the usage readout last
    /// measured — whichever is higher. `None` when neither is recent.
    pub fn plan_use(&self, harness: Option<AgentKind>) -> Option<f64> {
        let harness = harness?;
        let own = self
            .inner
            .plan_use
            .lock()
            .ok()
            .and_then(|slot| *slot)
            .filter(|(kind, _, at)| *kind == harness && at.elapsed() < PLAN_USE_FRESH)
            .map(|(_, used, _)| used);
        let fresh_ms = i64::try_from(PLAN_USE_FRESH.as_millis()).unwrap_or(i64::MAX);
        let now = i64::try_from(now_ms()).unwrap_or(i64::MAX);
        let measured =
            raum_core::usage::latest_plan_use(harness, now, fresh_ms).map(|pct| pct / 100.0);
        match (own, measured) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    /// The user's plan is nearly used up: Doppel's own background work
    /// (routine looks, studies, research) steps aside for the user's.
    /// Urgent things and anything the user asks for still run.
    pub fn backing_off(&self, cfg: &DoppelConfig, harness: Option<AgentKind>) -> bool {
        cfg.plan_ceiling_percent > 0
            && self
                .plan_use(harness)
                .is_some_and(|used| used * 100.0 >= f64::from(cfg.plan_ceiling_percent))
    }

    /// Visible, un-paused projects whose last beat is older than the interval.
    fn due_projects<R: Runtime>(&self, app: &AppHandle<R>) -> Vec<(String, PathBuf, DoppelConfig)> {
        let state: tauri::State<'_, AppHandleState> = app.state();
        let Ok(store) = state.config_store.lock() else {
            return Vec::new();
        };
        if !store.read_config().map_or(true, |c| c.doppel.enabled) {
            return Vec::new();
        }
        let now = now_ms();
        store
            .list_project_slugs()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|slug| {
                let project = store.read_project(&slug).ok().flatten()?;
                if project.hidden || !project.root_path.is_dir() {
                    return None;
                }
                // The settings in force here: a project may be switched
                // off, paused or beat at its own interval.
                let cfg = super::config_for_project(&store, &slug);
                if !cfg.enabled || cfg.paused || cfg.heartbeat_minutes == 0 {
                    return None;
                }
                let interval = u64::from(cfg.heartbeat_minutes) * 60_000;
                let ledger = self.ledger(&slug);
                let due = interval * ledger.tempo(now).heartbeat_factor();
                (!ledger.paused && now.saturating_sub(ledger.last_beat_ms) >= due).then_some((
                    slug,
                    project.root_path,
                    cfg,
                ))
            })
            .collect()
    }

    /// One heartbeat for one project: poll the watches, journal what is new,
    /// merge what the user allowed, and let triage look if anything changed.
    pub async fn beat<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        root: &Path,
        cfg: &DoppelConfig,
    ) {
        // A project raum has session history for but Doppel has not seen
        // work on yet (first run after an upgrade) starts from that history
        // instead of looking dormant.
        if self.ledger(slug).activity.last_turn_ms == 0 {
            let last = last_session_activity(app, slug);
            if last > 0 {
                self.mutate(slug, |ledger, _| {
                    ledger.activity.record_turn(last);
                    true
                });
            }
        }
        let before = self.ledger(slug);
        let tempo = before.tempo(now_ms());
        let observer = observer_harness(app, slug, cfg);
        // Merging is something the user switched on explicitly; only a mute
        // they made themselves switches it off again, not one Doppel learned.
        let user_muted_dependabot = cfg.is_muted(WATCH_DEPENDABOT_PRS)
            || before
                .rules
                .iter()
                .any(|r| !r.learned && r.watch.as_deref() == Some(WATCH_DEPENDABOT_PRS));
        let merging = cfg.auto_merge_dependabot != DependabotMerge::Off && !user_muted_dependabot;
        let muted = |w: &str| {
            if w == WATCH_DEPENDABOT_PRS && merging {
                // Needed for merging even when it is not being flagged.
                return false;
            }
            before.is_muted(w) || cfg.is_muted(w) || !tempo.runs(w)
        };
        let mut report = watch::collect(root, muted).await;
        // The user's own watches run whatever the tempo; a mute stops them,
        // whether in the settings or a standing instruction.
        let mut custom = cfg.clone();
        custom
            .muted
            .extend(before.rules.iter().filter_map(|r| r.watch.clone()));
        watch::collect_custom(root, &custom, &self.sources_path(slug), &mut report).await;

        // Where the fixes Doppel started ended up: a merged pull request is
        // what "handled" means, and the user hears about it.
        if before.awaits_fix_pr() {
            // The branches fixes were started on, whatever their prefix.
            let branches: Vec<String> = before
                .items
                .iter()
                .filter_map(|i| i.fix_branch.clone())
                .collect();
            if let Some(prs) = watch::fix_prs(root, &branches).await {
                let mut told = Vec::new();
                self.mutate(slug, |ledger, now| {
                    for (id, event) in ledger.note_fix_prs(&prs, now) {
                        if let Some(item) = ledger.items.iter().find(|i| i.id == id) {
                            told.push((id, fix_pr_line(item, event)));
                        }
                    }
                    !told.is_empty()
                });
                for (id, line) in told {
                    self.post(slug, ThreadRole::Event, &line, Some(&id));
                }
            }
        }

        let mut fresh = Vec::new();
        let mut cleared = Vec::new();
        let mut ideas_due = false;
        self.mutate(slug, |ledger, now| {
            let collected: Vec<&str> = report.collected.iter().map(String::as_str).collect();
            (fresh, cleared) = ledger.reconcile_facts(&collected, &report.facts, now);
            ledger.last_beat_ms = now;
            for watch in &report.collected {
                ledger.checked_at_ms.insert(watch.clone(), now);
            }
            ledger.blind = report.blind.iter().cloned().collect();
            ideas_due = cfg.ideas_days > 0
                && cfg.research == Autonomy::Auto
                && !ledger.is_muted(WATCH_IDEAS)
                && !cfg.is_muted(WATCH_IDEAS)
                && now.saturating_sub(ledger.last_ideas_ms) >= u64::from(cfg.ideas_days) * DAY_MS;
            if ideas_due {
                ledger.last_ideas_ms = now;
            }
            true
        });
        // Standing facts that are new or changed, and one-off reports.
        for fact in fresh.iter().chain(&report.events) {
            self.append_journal(
                slug,
                JournalEntry {
                    at_ms: now_ms(),
                    kind: JournalKind::Fact,
                    session: fact.watch.clone(),
                    key: Some(fact.key.clone()),
                    text: format!("{}\n{}", fact.summary, fact.detail)
                        .trim()
                        .to_string(),
                    ..JournalEntry::default()
                },
            );
        }
        for key in &cleared {
            self.append_journal(
                slug,
                JournalEntry {
                    at_ms: now_ms(),
                    kind: JournalKind::FactCleared,
                    session: key.split(':').next().unwrap_or_default().to_string(),
                    text: before
                        .facts
                        .get(key)
                        .map(|f| f.summary.clone())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| key.clone()),
                    ..JournalEntry::default()
                },
            );
        }

        if merging {
            let candidates = watch::merge_candidates(&report.dependabot, cfg.auto_merge_dependabot);
            for pr in candidates.into_iter().take(MAX_MERGES_PER_BEAT) {
                let number = pr.number.to_string();
                match gh::run(root, &["pr", "merge", &number, "--squash"]).await {
                    Ok(out) if out.ok => {
                        info!(
                            project = slug,
                            pr = pr.number,
                            "doppel: merged Dependabot PR"
                        );
                        self.post(
                            slug,
                            ThreadRole::Event,
                            &format!(
                                "Merged Dependabot PR #{} — {} (all checks green).",
                                pr.number, pr.title
                            ),
                            None,
                        );
                        self.mutate(slug, |ledger, now| {
                            ledger.note_merged(pr.number, &pr.url, &pr.title, now)
                        });
                    }
                    Ok(out) => {
                        let why = out
                            .stderr
                            .lines()
                            .next()
                            .unwrap_or("gh refused")
                            .to_string();
                        warn!(project = slug, pr = pr.number, error = %why, "doppel: merge failed");
                    }
                    Err(e) => {
                        warn!(project = slug, pr = pr.number, error = %e, "doppel: merge failed");
                    }
                }
            }
        }

        // Operate: run the probes the user allowed and tell triage when the
        // running system looks different from last time.
        let mut observed = false;
        if cfg.observe != Autonomy::Off && !muted(WATCH_OPERATIONS) {
            let probes: Vec<Probe> = before.knowledge.allowed_probes().cloned().collect();
            for probe in probes {
                let Some(result) = run_probe(root, &probe).await else {
                    continue;
                };
                let first_run = probe.last_run_ms == 0;
                let changed = result.digest != probe.last_digest;
                // The first run only sets the baseline — unless it fails.
                let report = changed && (!first_run || result.exit != Some(0));
                self.mutate(slug, |ledger, now| {
                    let Some(p) = ledger
                        .knowledge
                        .probes
                        .iter_mut()
                        .find(|p| p.id == probe.id)
                    else {
                        return false;
                    };
                    p.last_run_ms = now;
                    p.last_exit = result.exit;
                    p.last_digest.clone_from(&result.digest);
                    p.last_output.clone_from(&result.output);
                    if result.exit == Some(0) {
                        // Healthy again: if it fails later, that is news,
                        // whatever the user said about the last failure.
                        ledger.end_occurrence(&format!("{WATCH_OPERATIONS}:{}", probe.id));
                    }
                    true
                });
                if report {
                    observed = true;
                    self.append_journal(
                        slug,
                        JournalEntry {
                            at_ms: now_ms(),
                            kind: JournalKind::Fact,
                            session: WATCH_OPERATIONS.to_string(),
                            key: Some(format!("{WATCH_OPERATIONS}:{}", probe.id)),
                            text: format!(
                                "`{}` ({}) now exits with {} and prints:\n{}",
                                probe.command,
                                probe.purpose,
                                result
                                    .exit
                                    .map_or("a signal".to_string(), |c| c.to_string()),
                                result.output
                            ),
                            ..JournalEntry::default()
                        },
                    );
                }
            }
        }

        // Get to know the project: on the first heartbeat and then weekly.
        let study_due = before.knowledge.last_study_ms == 0
            || now_ms().saturating_sub(before.knowledge.last_study_ms) >= STUDY_EVERY_MS;
        // Throttled in memory as well: if the ledger cannot be saved (a full
        // disk), `last_study_ms` never sticks and every heartbeat would
        // study again.
        let attempted_recently = self
            .inner
            .study_attempts
            .lock()
            .ok()
            .and_then(|m| m.get(slug).copied())
            .is_some_and(|t| t.elapsed() < STUDY_RETRY);
        if study_due && !attempted_recently && !self.backing_off(cfg, observer) {
            if let Ok(mut m) = self.inner.study_attempts.lock() {
                m.insert(slug.to_string(), Instant::now());
            }
            if let Err(skip) = self.study(app, slug).await {
                debug!(project = %slug, ?skip, "doppel: study skipped");
            }
        }

        // Think over how its reports were taken once enough verdicts are in.
        if self.ledger(slug).reflection_due(now_ms()) && !self.backing_off(cfg, observer) {
            if let Err(skip) = self.reflect(app, slug).await {
                debug!(project = %slug, ?skip, "doppel: reflection skipped");
            }
        }

        emit_changed(app, slug);
        if ideas_due {
            let (svc, handle, owned) = (self.clone(), app.clone(), slug.to_string());
            tauri::async_runtime::spawn(async move {
                if let Err(skip) = svc.research(&handle, &owned, Research::Ideas, false).await {
                    debug!(project = %owned, ?skip, "doppel: ideas look skipped");
                }
            });
        }
        // Research the project's dependencies: a few per heartbeat, by tempo.
        if tempo.scout_batch() > 0
            && cfg.daily_scout_cap > 0
            && !muted(WATCH_DEPENDENCIES)
            && !self.backing_off(cfg, observer)
        {
            self.scout(app, slug, root, cfg, tempo).await;
        }

        // Always offer triage a look: a quiet project's facts wait in the
        // journal until its (long) look gap has passed, and that has to
        // happen even on a beat that found nothing new itself. `plan` skips
        // when there is nothing to look at.
        debug!(
            project = %slug,
            fresh = fresh.len(),
            cleared = cleared.len(),
            observed,
            "doppel: heartbeat done"
        );
        {
            if let Err(skip) = self.run(app, slug, Trigger::Background).await {
                debug!(project = %slug, ?skip, "doppel: heartbeat look skipped");
            }
        }
    }

    /// Whether Doppel may start a fix for `item_id` without being asked:
    /// never more than one in flight per project, a few per day, and never
    /// from text a stranger can write (an issue) — that would let anyone
    /// who can open an issue hand a coding agent its instructions.
    pub(super) fn may_auto_fix(&self, slug: &str, item_id: &str) -> bool {
        let ledger = self.ledger(slug);
        let since = now_ms().saturating_sub(DAY_MS);
        let in_flight = ledger
            .items
            .iter()
            .any(|i| i.dispatched && i.status == ItemStatus::Claimed);
        let today = ledger
            .items
            .iter()
            .filter(|i| i.dispatched && i.updated_at_ms >= since)
            .count();
        // Decided by what the look was shown, not by the label the model
        // put on the item: a look that read an issue can be talked into
        // calling its item anything.
        let from_strangers = ledger
            .items
            .iter()
            .find(|i| i.id == item_id)
            .is_none_or(|i| i.outside_input || i.watch.as_deref() == Some(WATCH_ISSUES));
        let ok = !in_flight && today < MAX_AUTO_FIXES_PER_DAY && !from_strangers;
        if !ok {
            info!(
                project = slug,
                item = item_id,
                in_flight,
                today,
                from_strangers,
                "doppel: not starting a fix on its own"
            );
        }
        ok
    }

    /// Tempo of every visible project, for splitting the daily budget.
    pub(crate) fn tempos(&self, state: &AppHandleState, now: u64) -> Vec<Tempo> {
        let slugs = state
            .config_store
            .lock()
            .ok()
            .and_then(|s| s.list_project_slugs().ok())
            .unwrap_or_default();
        slugs
            .iter()
            .map(|slug| self.ledger(slug).tempo(now))
            .collect()
    }

    /// Scouts run today across all projects.
    fn scouts_today(&self, state: &AppHandleState) -> usize {
        let since = now_ms().saturating_sub(DAY_MS);
        let slugs = state
            .config_store
            .lock()
            .ok()
            .and_then(|s| s.list_project_slugs().ok())
            .unwrap_or_default();
        slugs
            .iter()
            .map(|slug| {
                self.ledger(slug)
                    .runs
                    .iter()
                    .filter(|r| r.scout && r.at_ms >= since)
                    .count()
            })
            .sum()
    }

    /// Send cheap research agents online for the dependencies that are due:
    /// the ones the code leans on most, a few per heartbeat.
    async fn scout<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        root: &Path,
        cfg: &DoppelConfig,
        tempo: Tempo,
    ) {
        let (project_name, default_harness) = {
            let state: tauri::State<'_, AppHandleState> = app.state();
            if self.scouts_today(&state) >= cfg.daily_scout_cap as usize {
                return;
            }
            let Some(project) = state
                .config_store
                .lock()
                .ok()
                .and_then(|s| s.effective_project(slug).ok().flatten())
            else {
                return;
            };
            (project.name, project.agent_defaults.default)
        };
        let Some(harness) = resolve_observer_harness(cfg, default_harness) else {
            return;
        };
        // Scouts are many cheap agents online: they need the web, and a
        // model known to be cheap — pinned by the user or the harness's own
        // cheap default, never whatever the harness happens to default to.
        let Some(contract) = harness_for(harness) else {
            return;
        };
        if !contract.capabilities().online() {
            debug!(
                project = slug,
                ?harness,
                "doppel: no scouting, harness has no web tools"
            );
            return;
        }
        if cfg.model_for(harness).is_none() && contract.default_model(ModelTier::Cheap).is_none() {
            debug!(
                project = slug,
                ?harness,
                "doppel: no scouting, pin a cheap Doppel model for this harness"
            );
            return;
        }
        let owned_root = root.to_path_buf();
        let ranked = tauri::async_runtime::spawn_blocking(move || rank_dependencies(&owned_root))
            .await
            .unwrap_or_default();
        let ledger = self.ledger(slug);
        // A full ledger cannot take a finding: do not pay for one.
        if ledger.live_count() >= cfg.max_open as usize {
            return;
        }
        let due = due_for_scouting(
            &ranked,
            &ledger.scouted,
            now_ms(),
            tempo.scout_cooldown_ms(),
            tempo.scout_batch(),
        );
        for target in due {
            let (usage_root, needles) = (root.to_path_buf(), target.dep.import_needles());
            let usage =
                tauri::async_runtime::spawn_blocking(move || usage_excerpts(&usage_root, &needles))
                    .await
                    .unwrap_or_default();
            let ledger = self.ledger(slug);
            let prompt = build_scout_prompt(
                &project_name,
                &root.to_string_lossy(),
                &ledger,
                &target.dep,
                target.files,
                &usage,
            );
            let model = cfg
                .model_for(harness)
                .cloned()
                .or_else(|| default_observer_model(harness));
            let scratch = self.run_dir(slug);
            let Some(spec) = headless_spec(
                harness,
                HeadlessMode::Scout {
                    schema: &ops_schema(),
                },
                model.as_ref(),
                SCOUT_SYSTEM_PROMPT,
                &prompt,
                root,
                &scratch,
            ) else {
                return;
            };
            let job = Job {
                harness,
                spec,
                scratch,
            };
            let started = Instant::now();
            let (result, usage) = match self.exec(&job, SCOUT_TIMEOUT).await {
                Ok((stdout, last)) => (
                    HeadlessOutput::parse(harness, &stdout, last.as_deref()),
                    RunUsage::parse(harness, &stdout),
                ),
                Err(e) => (Err(e), RunUsage::default()),
            };
            let mut record = RunRecord {
                at_ms: now_ms(),
                scout: true,
                harness: Some(harness),
                model: job.spec.model.clone(),
                duration_ms: started.elapsed().as_millis() as u64,
                cost_usd: usage.cost_usd,
                input_tokens: usage.input_tokens + usage.cached_tokens,
                output_tokens: usage.output_tokens,
                ..RunRecord::default()
            };
            let key = target.dep.key();
            let version = target.dep.version().to_string();
            let files = target.files;
            let mut added: Vec<(String, String)> = Vec::new();
            self.mutate(slug, |ledger, now| {
                // The cooldown starts only when the scout actually answered:
                // an auth error or a usage limit must not mark the package
                // as researched for weeks.
                // A scout that failed is tried again tomorrow, not on every
                // heartbeat: one package that cannot be researched must not
                // use up the day's scouts for every project.
                let last_ms = if result.is_ok() {
                    now
                } else {
                    now.saturating_sub(tempo.scout_cooldown_ms().saturating_sub(DAY_MS))
                };
                ledger.scouted.insert(
                    key.clone(),
                    ScoutState {
                        last_ms,
                        version: version.clone(),
                        files,
                    },
                );
                match result {
                    Ok(mut out) => {
                        // A scout reports one finding and may note a fact.
                        out.ops
                            .ops
                            .retain(|op| matches!(op.op.trim(), "add" | "know"));
                        for op in &mut out.ops.ops {
                            if op.op.trim() == "add" {
                                op.watch = Some(WATCH_DEPENDENCIES.to_string());
                                // Version in the source: a finding the user
                                // turned down for 2.10 may be raised again
                                // once the project is on 3.0.
                                op.sources = Some(vec![format!("{key}@{version}")]);
                                op.mode = None;
                            }
                        }
                        let limits = LedgerLimits {
                            max_open: cfg.max_open as usize,
                            // A scout reads the web.
                            outside_input: true,
                            ..LedgerLimits::default()
                        };
                        let report = ledger.apply_ops(&out.ops, limits, now);
                        record.added = report.added;
                        record.outcome = if report.changed() {
                            RunOutcome::Changed
                        } else {
                            RunOutcome::Nothing
                        };
                        added = report
                            .added_ids
                            .iter()
                            .filter_map(|id| ledger.items.iter().find(|i| &i.id == id))
                            .map(|i| (i.id.clone(), i.title.clone()))
                            .collect();
                        info!(project = slug, dependency = %key, ?report, "doppel: scout finished");
                    }
                    Err(e) => {
                        warn!(project = slug, dependency = %key, error = %e, "doppel: scout failed");
                        record.outcome = RunOutcome::Failed;
                        record.error = Some(e);
                    }
                }
                ledger.record_run(record);
                true
            });
            for (id, title) in &added {
                self.post(
                    slug,
                    ThreadRole::Event,
                    &format!("Dependency research: {title}"),
                    Some(id),
                );
            }
            emit_changed(app, slug);
        }
    }

    /// Study the project: read what was run in its sessions and which
    /// infrastructure files it has, and let the triage model write down how
    /// it is deployed and which read-only probes would show its health.
    pub async fn study<R: Runtime>(&self, app: &AppHandle<R>, slug: &str) -> Result<(), RunSkip> {
        let (svc, handle, owned) = (self.clone(), app.clone(), slug.to_string());
        let (job, observe_auto) =
            tauri::async_runtime::spawn_blocking(move || svc.plan_study(&handle, &owned))
                .await
                .map_err(|_| RunSkip::UnknownProject)??;
        if !self
            .inner
            .running
            .lock()
            .is_ok_and(|mut r| r.insert(slug.to_string()))
        {
            return Err(RunSkip::AlreadyRunning);
        }
        emit_changed(app, slug);

        let started = Instant::now();
        let (result, usage) = match self.exec(&job, RUN_TIMEOUT).await {
            Ok((stdout, last)) => (
                HeadlessOutput::parse(job.harness, &stdout, last.as_deref()),
                RunUsage::parse(job.harness, &stdout),
            ),
            Err(e) => (Err(e), RunUsage::default()),
        };
        let mut record = RunRecord {
            at_ms: now_ms(),
            study: true,
            harness: Some(job.harness),
            model: job.spec.model.clone(),
            duration_ms: started.elapsed().as_millis() as u64,
            cost_usd: usage.cost_usd,
            input_tokens: usage.input_tokens + usage.cached_tokens,
            output_tokens: usage.output_tokens,
            ..RunRecord::default()
        };
        let (svc, owned) = (self.clone(), slug.to_string());
        let summary = tauri::async_runtime::spawn_blocking(move || {
            let mut summary = None;
            svc.mutate(&owned, |ledger, now| {
                // Studied, whatever came of it: do not retry every heartbeat.
                ledger.knowledge.last_study_ms = now;
                match result {
                    Ok(mut out) => {
                        // A study only ever learns; it cannot touch items.
                        out.ops
                            .ops
                            .retain(|op| matches!(op.op.trim(), "know" | "forget" | "probe"));
                        let probes_before = ledger.knowledge.probes.len();
                        let limits = LedgerLimits {
                            observe_auto,
                            ..LedgerLimits::default()
                        };
                        let report = ledger.apply_ops(&out.ops, limits, now);
                        record.outcome = if report.changed() {
                            RunOutcome::Changed
                        } else {
                            RunOutcome::Nothing
                        };
                        let proposed: Vec<String> = ledger.knowledge.probes[probes_before..]
                            .iter()
                            .map(|p| format!("`{}`", p.command))
                            .collect();
                        if report.changed() {
                            summary =
                                Some(study_summary(report.knowledge, &proposed, observe_auto));
                        }
                        info!(project = %owned, ?report, "doppel: study finished");
                    }
                    Err(e) => {
                        // Not studied after all: try again tomorrow rather
                        // than in a week — a project nothing is known about
                        // is treated as quiet.
                        ledger.knowledge.last_study_ms = now
                            .saturating_sub(STUDY_EVERY_MS.saturating_sub(DAY_MS))
                            .max(1);
                        warn!(project = %owned, error = %e, "doppel: study failed");
                        record.outcome = RunOutcome::Failed;
                        record.error = Some(e);
                    }
                }
                ledger.record_run(record);
                true
            });
            summary
        })
        .await
        .ok()
        .flatten();

        if let Ok(mut r) = self.inner.running.lock() {
            r.remove(slug);
        }
        if let Some(summary) = summary {
            self.post(slug, ThreadRole::Doppel, &summary, None);
        }
        emit_changed(app, slug);
        Ok(())
    }

    /// Think over how Doppel's reports were taken and keep its lessons about
    /// this developer current. A cheap run with nothing to read but what
    /// raum hands it; it can only write lessons (and propose recording a
    /// convention the developer keeps repeating to their agents).
    pub async fn reflect<R: Runtime>(&self, app: &AppHandle<R>, slug: &str) -> Result<(), RunSkip> {
        let (svc, handle, owned) = (self.clone(), app.clone(), slug.to_string());
        let (job, max_open) =
            tauri::async_runtime::spawn_blocking(move || svc.plan_reflect(&handle, &owned))
                .await
                .map_err(|_| RunSkip::UnknownProject)??;
        if !self
            .inner
            .running
            .lock()
            .is_ok_and(|mut r| r.insert(slug.to_string()))
        {
            return Err(RunSkip::AlreadyRunning);
        }
        emit_changed(app, slug);

        let started = Instant::now();
        let (result, usage) = match self.exec(&job, RUN_TIMEOUT).await {
            Ok((stdout, last)) => (
                HeadlessOutput::parse(job.harness, &stdout, last.as_deref()),
                RunUsage::parse(job.harness, &stdout),
            ),
            Err(e) => (Err(e), RunUsage::default()),
        };
        let mut record = RunRecord {
            at_ms: now_ms(),
            // Budgeted like a study: background upkeep, not a look.
            study: true,
            harness: Some(job.harness),
            model: job.spec.model.clone(),
            duration_ms: started.elapsed().as_millis() as u64,
            cost_usd: usage.cost_usd,
            input_tokens: usage.input_tokens + usage.cached_tokens,
            output_tokens: usage.output_tokens,
            ..RunRecord::default()
        };
        let (svc, owned) = (self.clone(), slug.to_string());
        let learned = tauri::async_runtime::spawn_blocking(move || {
            let mut learned = Vec::new();
            svc.mutate(&owned, |ledger, now| {
                // Thought over, whatever came of it.
                ledger.last_reflect_ms = now;
                match result {
                    Ok(mut out) => {
                        out.ops
                            .ops
                            .retain(|op| matches!(op.op.trim(), "lesson" | "unlesson" | "add"));
                        let limits = LedgerLimits {
                            max_open,
                            allow_lessons: true,
                            ..LedgerLimits::default()
                        };
                        let report = ledger.apply_ops(&out.ops, limits, now);
                        record.outcome = if report.changed() {
                            RunOutcome::Changed
                        } else {
                            RunOutcome::Nothing
                        };
                        record.added = report.added;
                        info!(project = %owned, ?report, "doppel: reflection finished");
                        learned = report.learned;
                    }
                    Err(e) => {
                        warn!(project = %owned, error = %e, "doppel: reflection failed");
                        record.outcome = RunOutcome::Failed;
                        record.error = Some(e);
                    }
                }
                ledger.record_run(record);
                true
            });
            learned
        })
        .await
        .unwrap_or_default();

        if let Ok(mut r) = self.inner.running.lock() {
            r.remove(slug);
        }
        // Learning is never silent: every lesson is said once, and can be
        // dropped from "What it knows".
        for lesson in &learned {
            self.post(
                slug,
                ThreadRole::Doppel,
                &format!("Learned: {lesson}"),
                None,
            );
        }
        emit_changed(app, slug);
        Ok(())
    }

    fn plan_reflect<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
    ) -> Result<(Job, usize), RunSkip> {
        let state: tauri::State<'_, AppHandleState> = app.state();
        let (cfg, project) = {
            let store = state.config_store.lock().map_err(|_| RunSkip::Disabled)?;
            let cfg = super::config_for_project(&store, slug);
            let project = store
                .effective_project(slug)
                .ok()
                .flatten()
                .ok_or(RunSkip::UnknownProject)?;
            (cfg, project)
        };
        if !cfg.enabled {
            return Err(RunSkip::Disabled);
        }
        if self.is_running(slug) {
            return Err(RunSkip::AlreadyRunning);
        }
        let ledger = self.ledger(slug);
        let harness = resolve_observer_harness(&cfg, project.agent_defaults.default)
            .ok_or(RunSkip::NoHarness)?;
        let model = cfg
            .model_for(harness)
            .cloned()
            .or_else(|| default_observer_model(harness));
        let now = now_ms();
        let (said, prompts) = {
            let _io = self.inner.io.lock();
            let mut said: Vec<ThreadMessage> = self
                .store
                .read_thread(slug, THREAD_CONTEXT)
                .into_iter()
                .filter(|m| m.role == ThreadRole::User)
                .collect();
            said.drain(..said.len().saturating_sub(REFLECT_SAID));
            // The developer's own prompts to their agents, whether or not
            // a look has consumed them yet.
            let mut prompts: Vec<JournalEntry> = self
                .store
                .journal_since(slug, 0)
                .into_iter()
                .filter(|e| e.kind == JournalKind::Prompt)
                .collect();
            prompts.drain(..prompts.len().saturating_sub(REFLECT_PROMPTS));
            (said, prompts)
        };
        let prompt = build_reflect_prompt(&project.name, &ledger, &said, &prompts, now);
        let scratch = self.run_dir(slug);
        // Nothing to look up: it runs in its own empty directory.
        let spec = headless_spec(
            harness,
            HeadlessMode::Triage {
                schema: &ops_schema(),
            },
            model.as_ref(),
            SYSTEM_PROMPT,
            &prompt,
            &scratch,
            &scratch,
        )
        .ok_or(RunSkip::NoHarness)?;
        Ok((
            Job {
                harness,
                spec,
                scratch,
            },
            cfg.max_open as usize,
        ))
    }

    fn plan_study<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
    ) -> Result<(Job, bool), RunSkip> {
        let state: tauri::State<'_, AppHandleState> = app.state();
        let (cfg, project) = {
            let store = state.config_store.lock().map_err(|_| RunSkip::Disabled)?;
            let cfg = super::config_for_project(&store, slug);
            let project = store
                .effective_project(slug)
                .ok()
                .flatten()
                .ok_or(RunSkip::UnknownProject)?;
            (cfg, project)
        };
        if !cfg.enabled {
            return Err(RunSkip::Disabled);
        }
        if self.is_running(slug) {
            return Err(RunSkip::AlreadyRunning);
        }
        let ledger = self.ledger(slug);
        let harness = resolve_observer_harness(&cfg, project.agent_defaults.default)
            .ok_or(RunSkip::NoHarness)?;
        let model = cfg
            .model_for(harness)
            .cloned()
            .or_else(|| default_observer_model(harness));
        let root = project.root_path.clone();

        // The project's chats: every session in the root and its worktrees.
        let mut cwds = vec![root.clone()];
        cwds.extend(
            git(&root, &["worktree", "list", "--porcelain"])
                .lines()
                .filter_map(|l| l.strip_prefix("worktree "))
                .map(PathBuf::from)
                .filter(|p| *p != root),
        );
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
        let ran = project_shell_commands(&cwds, &home, STUDY_TRANSCRIPTS);
        let ops = ops_commands(&ran, STUDY_COMMANDS);
        let infra: Vec<String> = INFRA_FILES
            .iter()
            .filter(|f| root.join(f.trim_end_matches('/')).exists())
            .map(ToString::to_string)
            .collect();

        let can_read_repo = harness_for(harness).is_some_and(|h| h.capabilities().reads_repo);
        let prompt = build_study_prompt(
            &project.name,
            &root.to_string_lossy(),
            &ledger,
            &ops,
            &infra,
            can_read_repo,
        );
        let scratch = self.run_dir(slug);
        let spec = headless_spec(
            harness,
            HeadlessMode::Triage {
                schema: &ops_schema(),
            },
            model.as_ref(),
            SYSTEM_PROMPT,
            &prompt,
            &root,
            &scratch,
        )
        .ok_or(RunSkip::NoHarness)?;
        Ok((
            Job {
                harness,
                spec,
                scratch,
            },
            cfg.observe == Autonomy::Auto,
        ))
    }

    /// The user wrote to Doppel: record it and answer.
    pub async fn chat<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        text: &str,
    ) -> Result<(), RunSkip> {
        self.post(slug, ThreadRole::User, text, None);
        self.append_journal(
            slug,
            JournalEntry {
                at_ms: now_ms(),
                kind: JournalKind::UserMessage,
                text: text.trim().to_string(),
                ..JournalEntry::default()
            },
        );
        emit_changed(app, slug);
        // A look may be in flight; the answer has to wait for it.
        let deadline = Instant::now() + RUN_TIMEOUT;
        loop {
            match self.run(app, slug, Trigger::Chat).await {
                Err(RunSkip::AlreadyRunning) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(750)).await;
                }
                Err(skip) => {
                    self.post(
                        slug,
                        ThreadRole::Event,
                        &format!("Doppel could not answer ({}).", skip_text(skip)),
                        None,
                    );
                    emit_changed(app, slug);
                    return Err(skip);
                }
                Ok(()) => return Ok(()),
            }
        }
    }

    /// Run triage for `slug` now.
    pub async fn run<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        trigger: Trigger,
    ) -> Result<(), RunSkip> {
        let (svc, handle, owned) = (self.clone(), app.clone(), slug.to_string());
        let plan = tauri::async_runtime::spawn_blocking(move || svc.plan(&handle, &owned, trigger))
            .await
            .map_err(|_| RunSkip::UnknownProject)??;

        if !self
            .inner
            .running
            .lock()
            .is_ok_and(|mut r| r.insert(slug.to_string()))
        {
            return Err(RunSkip::AlreadyRunning);
        }
        if let Ok(mut m) = self.inner.last_run_at.lock() {
            m.insert(slug.to_string(), Instant::now());
        }
        emit_changed(app, slug);

        let started = Instant::now();
        let (result, usage) = match self.exec(&plan.job, RUN_TIMEOUT).await {
            Ok((stdout, last)) => (
                HeadlessOutput::parse(plan.job.harness, &stdout, last.as_deref()),
                // Counted even when the answer was unusable: it was still spent.
                RunUsage::parse(plan.job.harness, &stdout),
            ),
            Err(e) => (Err(e), RunUsage::default()),
        };
        // Instructions meant for every project go to `config.toml`, and
        // nothing may be added from a watch that is switched off everywhere.
        let checked_root = plan.job.spec.reads_repo.then(|| plan.job.spec.cwd.clone());
        let result = result.map(|mut out| {
            let state: tauri::State<'_, AppHandleState> = app.state();
            apply_global_ops(&state, &mut out.ops, trigger == Trigger::Chat);
            // A look that could read the repository has to have pointed at
            // files that exist.
            if let Some(root) = &checked_root {
                let invented = raum_core::doppel::verify_evidence(&mut out.ops, |path| {
                    file_lines(&root.join(path))
                });
                if invented > 0 {
                    info!(
                        project = slug,
                        invented, "doppel: dropped adds with made-up evidence"
                    );
                }
            }
            out
        });
        let mut record = RunRecord {
            at_ms: now_ms(),
            manual: trigger != Trigger::Background,
            harness: Some(plan.job.harness),
            model: plan.job.spec.model.clone(),
            cost_usd: usage.cost_usd,
            input_tokens: usage.input_tokens + usage.cached_tokens,
            output_tokens: usage.output_tokens,
            duration_ms: started.elapsed().as_millis() as u64,
            ..RunRecord::default()
        };
        let limits = LedgerLimits {
            max_open: plan.max_open,
            allow_rules: trigger == Trigger::Chat,
            // A probe proposed by a look that read outside text waits for
            // the user even when probes are otherwise run unasked.
            observe_auto: plan.observe == Autonomy::Auto && !plan.outside_input,
            allow_lessons: false,
            outside_input: plan.outside_input,
        };
        let cursor = plan.journal_cursor;
        let skipped_facts = plan.fact_keys.clone();
        let stages = plan.source_stages.clone();
        let (svc, owned) = (self.clone(), slug.to_string());
        let outcome = tauri::async_runtime::spawn_blocking(move || {
            let mut outcome = Outcome::default();
            svc.mutate(&owned, |ledger, now| {
                match result {
                    Ok(out) => {
                        let report = ledger.apply_ops(&out.ops, limits, now);
                        // A card from a custom watch or routine sits in the
                        // stage that source declared.
                        for id in &report.added_ids {
                            if let Some(item) = ledger.item_mut(id) {
                                item.source_stage =
                                    item.watch.as_deref().and_then(|w| stages.get(w).copied());
                            }
                        }
                        record.added = report.added;
                        record.resolved = report.resolved;
                        record.outcome = if report.changed() {
                            RunOutcome::Changed
                        } else {
                            RunOutcome::Nothing
                        };
                        // Only a successful look consumes the journal; a
                        // failed one retries the same entries next time.
                        ledger.journal_cursor = ledger.journal_cursor.max(cursor);
                        info!(project = %owned, ?report, "doppel: triage finished");
                        outcome.added = report
                            .added_ids
                            .iter()
                            .filter_map(|id| ledger.items.iter().find(|i| &i.id == id))
                            .map(|i| (i.id.clone(), i.title.clone()))
                            .collect();
                        // Stronger agents are expensive: one per look.
                        outcome.escalation = report.escalations.into_iter().next();
                        outcome.reply = out.ops.reply;
                    }
                    Err(e) => {
                        warn!(project = %owned, error = %e, "doppel: triage failed");
                        // Three failures in a row on the same entries: move
                        // on, or every look from now on is spent on them.
                        let failing = ledger
                            .runs
                            .iter()
                            .rev()
                            .filter(|r| is_look(r) || r.manual)
                            .take(2)
                            .filter(|r| r.outcome == RunOutcome::Failed)
                            .count();
                        if failing == 2 {
                            ledger.journal_cursor = ledger.journal_cursor.max(cursor);
                            // The chatter is given up; what the watches
                            // reported is not. Forgetting their digests has
                            // the next heartbeat report them afresh.
                            for key in &skipped_facts {
                                ledger.facts.remove(key);
                            }
                        }
                        record.outcome = RunOutcome::Failed;
                        record.error = Some(e.clone());
                        outcome.error = Some(e);
                    }
                }
                ledger.record_run(record);
                true
            });
            outcome
        })
        .await
        .unwrap_or_default();

        if let Ok(mut r) = self.inner.running.lock() {
            r.remove(slug);
        }
        for (id, title) in &outcome.added {
            self.post(slug, ThreadRole::Event, &format!("New: {title}"), Some(id));
        }
        if trigger == Trigger::Chat {
            match (&outcome.reply, &outcome.error) {
                (Some(reply), _) if !reply.trim().is_empty() => {
                    self.post(slug, ThreadRole::Doppel, reply, None);
                }
                (_, Some(error)) => self.post(
                    slug,
                    ThreadRole::Event,
                    &format!(
                        "I could not answer just now ({}). Nothing was lost; ask again.",
                        error.lines().next().unwrap_or("unknown error")
                    ),
                    None,
                ),
                _ => self.post(slug, ThreadRole::Doppel, "Noted.", None),
            }
        }
        emit_changed(app, slug);

        if let Some(escalation) = outcome.escalation {
            match escalation.mode {
                EscalationMode::Research if plan.research == Autonomy::Auto => {
                    let (svc, handle, owned) = (self.clone(), app.clone(), slug.to_string());
                    tauri::async_runtime::spawn(async move {
                        let what = Research::Item(escalation.item_id);
                        if let Err(skip) = svc.research(&handle, &owned, what, false).await {
                            debug!(project = %owned, ?skip, "doppel: research skipped");
                        }
                    });
                }
                EscalationMode::Fix
                    if plan.fix == Autonomy::Auto
                        && self.may_auto_fix(slug, &escalation.item_id) =>
                {
                    super::dispatch::spawn_auto_fix(app, slug, &escalation.item_id);
                }
                // `Ask`: nothing runs, but the card says what Doppel would
                // do next, so the recommendation is not lost.
                EscalationMode::Research | EscalationMode::Fix => {
                    let ask = match escalation.mode {
                        EscalationMode::Research => plan.research == Autonomy::Ask,
                        EscalationMode::Fix => plan.fix == Autonomy::Ask,
                    };
                    if ask {
                        let mode = escalation.mode;
                        let changed = self.mutate(slug, |ledger, _| {
                            ledger.item_mut(&escalation.item_id).is_some_and(|item| {
                                let changed = item.recommended != Some(mode);
                                item.recommended = Some(mode);
                                changed
                            })
                        });
                        if changed {
                            emit_changed(app, slug);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Dispatch the stronger agent, read-only. `manual` (the user pressed the
    /// button) bypasses the autonomy setting and the daily budget.
    pub async fn research<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        what: Research,
        manual: bool,
    ) -> Result<(), RunSkip> {
        let key = (
            slug.to_string(),
            match &what {
                Research::Item(id) => id.clone(),
                Research::Ideas => String::new(),
            },
        );
        let (svc, handle, owned, target) =
            (self.clone(), app.clone(), slug.to_string(), what.clone());
        let job = tauri::async_runtime::spawn_blocking(move || {
            svc.plan_research(&handle, &owned, &target, manual)
        })
        .await
        .map_err(|_| RunSkip::UnknownProject)??;

        if !self
            .inner
            .researching
            .lock()
            .is_ok_and(|mut r| r.insert(key.clone()))
        {
            return Err(RunSkip::AlreadyRunning);
        }
        emit_changed(app, slug);

        let started = Instant::now();
        let (result, usage) = match self.exec(&job, RESEARCH_TIMEOUT).await {
            Ok((stdout, last)) => (
                parse_research(job.harness, &stdout, last.as_deref()).map(|(report, _)| report),
                RunUsage::parse(job.harness, &stdout),
            ),
            Err(e) => (Err(e), RunUsage::default()),
        };
        let mut record = RunRecord {
            at_ms: now_ms(),
            strong: true,
            cost_usd: usage.cost_usd,
            input_tokens: usage.input_tokens + usage.cached_tokens,
            output_tokens: usage.output_tokens,
            harness: Some(job.harness),
            model: job.spec.model.clone(),
            duration_ms: started.elapsed().as_millis() as u64,
            ..RunRecord::default()
        };
        let item_id = match &what {
            Research::Item(id) => Some(id.clone()),
            Research::Ideas => None,
        };
        match &result {
            Ok(report) => {
                record.outcome = RunOutcome::Changed;
                // The full report lives on the card; the thread gets the
                // gist, so the same wall of text is not shown twice.
                let said = match &item_id {
                    Some(_) => {
                        let gist: String = report.chars().take(280).collect();
                        if gist.len() < report.len() {
                            format!("Investigation finished. {gist}… (full report on the card)")
                        } else {
                            format!("Investigation finished. {gist}")
                        }
                    }
                    None => report.clone(),
                };
                self.post(slug, ThreadRole::Doppel, &said, item_id.as_deref());
                if item_id.is_none() {
                    // Ideas become ledger items through the normal triage
                    // path, with its cap and its memory of what was rejected.
                    self.append_journal(
                        slug,
                        JournalEntry {
                            at_ms: now_ms(),
                            kind: JournalKind::Fact,
                            session: WATCH_IDEAS.to_string(),
                            text: report.clone(),
                            ..JournalEntry::default()
                        },
                    );
                }
            }
            Err(e) => {
                warn!(project = slug, error = %e, "doppel: research failed");
                record.outcome = RunOutcome::Failed;
                record.error = Some(e.clone());
                self.post(
                    slug,
                    ThreadRole::Event,
                    &format!("The investigation failed: {e}"),
                    item_id.as_deref(),
                );
            }
        }
        let (svc, owned) = (self.clone(), slug.to_string());
        let attach = item_id.clone().zip(result.ok());
        let _ = tauri::async_runtime::spawn_blocking(move || {
            svc.mutate(&owned, |ledger, now| {
                if let Some((id, report)) = &attach {
                    ledger.set_research(id, report, now);
                }
                ledger.record_run(record);
                true
            });
        })
        .await;

        if let Ok(mut r) = self.inner.researching.lock() {
            r.remove(&key);
        }
        emit_changed(app, slug);
        if item_id.is_none() {
            self.schedule(app, slug, Duration::from_secs(1));
        }
        Ok(())
    }

    /// Everything a triage run needs, gathered on a blocking thread: gates,
    /// harness choice, the rendered prompt.
    fn plan<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        trigger: Trigger,
    ) -> Result<RunPlan, RunSkip> {
        let state: tauri::State<'_, AppHandleState> = app.state();
        let (cfg, project, sessions) = {
            let store = state.config_store.lock().map_err(|_| RunSkip::Disabled)?;
            let cfg = super::config_for_project(&store, slug);
            let project = store
                .effective_project(slug)
                .ok()
                .flatten()
                .ok_or(RunSkip::UnknownProject)?;
            let sessions = store
                .read_sessions()
                .map(|s| s.sessions)
                .unwrap_or_default();
            (cfg, project, sessions)
        };
        if !cfg.enabled {
            return Err(RunSkip::Disabled);
        }
        if self.is_running(slug) {
            return Err(RunSkip::AlreadyRunning);
        }
        let ledger = self.ledger(slug);
        let (journal, thread, window_end) = {
            let _io = self.inner.io.lock();
            // Oldest first, and only as many as one look is shown: the
            // cursor then moves just past these, and a backlog is worked
            // through look by look instead of being skipped.
            let mut journal = self.store.journal_since(slug, ledger.journal_cursor);
            // What cannot wait is shown now even when it sits behind a
            // backlog of session chatter. It stays unread — the cursor only
            // moves past the window — and is not raised twice: a watch
            // report is identified by its source.
            let behind: Vec<JournalEntry> = journal
                .iter()
                .skip(raum_core::doppel::MAX_JOURNAL_ENTRIES)
                .filter(|e| {
                    e.kind == JournalKind::Fact && NEVER_AUTO_MUTED.contains(&e.session.as_str())
                })
                .take(URGENT_AHEAD)
                .cloned()
                .collect();
            journal.truncate(raum_core::doppel::MAX_JOURNAL_ENTRIES);
            let window_end = journal.last().map(|e| e.seq);
            journal.extend(behind);
            (
                journal,
                self.store.read_thread(slug, THREAD_CONTEXT),
                window_end,
            )
        };
        if trigger == Trigger::Background {
            if ledger.paused || cfg.paused {
                return Err(RunSkip::Paused);
            }
            let now = now_ms();
            let last_look = ledger
                .runs
                .iter()
                .rev()
                .find(|r| is_look(r))
                .map_or(0, |r| r.at_ms);
            // A landed item earns one look for its verdict, not one per
            // heartbeat until the budget is gone.
            let has_landed = ledger
                .items
                .iter()
                .any(|i| i.status == ItemStatus::Landed && i.updated_at_ms > last_look);
            if journal.is_empty() && !has_landed {
                return Err(RunSkip::NothingNew);
            }
            // How soon it may look again, and how much of the daily budget
            // it gets, follow the project's tempo — except for what cannot
            // wait: a failing health check, deployment or build, or a
            // vulnerability, is looked at now even in a quiet project.
            let tempo = ledger.tempo(now);
            let urgent = journal.iter().any(|e| {
                e.kind == JournalKind::Fact && NEVER_AUTO_MUTED.contains(&e.session.as_str())
            });
            // A routine the user scheduled is looked at on time, but within
            // the budget and the plan back-off below.
            let scheduled = journal.iter().any(|e| {
                e.kind == JournalKind::Fact && raum_core::doppel::sources::is_routine(&e.session)
            });
            let gap = if urgent || scheduled {
                Tempo::Active.look_gap_ms()
            } else {
                tempo.look_gap_ms()
            };
            if now.saturating_sub(last_look) < gap {
                // Not lost: the entries stay in the journal for the next look.
                return Err(RunSkip::NothingNew);
            }
            // The user's plan is nearly used up: routine looks wait.
            let observer = resolve_observer_harness(&cfg, project.agent_defaults.default);
            if !urgent && self.backing_off(&cfg, observer) {
                return Err(RunSkip::PlanNearlyUsed);
            }
            let share = budget_share(cfg.daily_run_cap, tempo, &self.tempos(&state, now), 3);
            if runs_today(&ledger, false) >= share as usize {
                return Err(RunSkip::DailyCap);
            }
        }

        let harness = resolve_observer_harness(&cfg, project.agent_defaults.default)
            .ok_or(RunSkip::NoHarness)?;
        let model = cfg
            .model_for(harness)
            .cloned()
            .or_else(|| default_observer_model(harness));
        let root = project.root_path.clone();
        let scratch = self.run_dir(slug);
        let active: Vec<ActiveSession> = sessions
            .iter()
            .filter(|s| s.project_slug.as_deref() == Some(slug) && s.kind != AgentKind::Shell)
            .map(active_session)
            .collect();

        let strong_left = runs_today(&ledger, true) < cfg.daily_strong_cap as usize;
        let git = git_facts(&root);
        let root_str = root.to_string_lossy();
        let playbook = read_playbook(&root);
        let look_at = now_ms();
        let mut said: Vec<ThreadMessage> = thread
            .iter()
            .filter(|m| {
                m.role == ThreadRole::User && look_at.saturating_sub(m.at_ms) < SAID_FRESH_MS
            })
            .cloned()
            .collect();
        said.drain(..said.len().saturating_sub(SAID_SHOWN));
        let prompt = build_prompt(&ObserverContext {
            project_name: &project.name,
            project_root: &root_str,
            ledger: &ledger,
            sessions: &active,
            journal: &journal,
            git: &git,
            max_open: cfg.max_open as usize,
            can_read_repo: harness_for(harness).is_some_and(|h| h.capabilities().reads_repo),
            global_instructions: &cfg.instructions,
            // A background look still knows what the developer said to
            // Doppel lately — a wish that never became a standing
            // instruction must not be forgotten one look later.
            thread: if trigger == Trigger::Chat {
                &thread
            } else {
                &said
            },
            chat: trigger == Trigger::Chat,
            may_research: cfg.research != Autonomy::Off && strong_left,
            may_fix: cfg.fix != Autonomy::Off,
            now_ms: now_ms(),
            playbook: &playbook,
        });
        let spec = headless_spec(
            harness,
            HeadlessMode::Triage {
                schema: &ops_schema(),
            },
            model.as_ref(),
            SYSTEM_PROMPT,
            &prompt,
            &root,
            &scratch,
        )
        .ok_or(RunSkip::NoHarness)?;
        Ok(RunPlan {
            job: Job {
                harness,
                spec,
                scratch,
            },
            max_open: cfg.max_open as usize,
            journal_cursor: window_end.unwrap_or(ledger.journal_cursor),
            fact_keys: journal.iter().filter_map(|e| e.key.clone()).collect(),
            // Built-ins by the registry; a custom watch unless the user vouched
            // for it in their own config; a routine from `.raum.toml`.
            outside_input: journal.iter().any(|e| {
                e.kind == JournalKind::Fact
                    && raum_core::doppel::sources::outside_written(&e.session, &cfg)
            }) || ledger
                .items
                .iter()
                .any(|i| i.status.is_live() && i.outside_input),
            research: cfg.research,
            fix: cfg.fix,
            observe: cfg.observe,
            source_stages: raum_core::doppel::sources::declared_stages(&cfg),
        })
    }

    fn plan_research<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        what: &Research,
        manual: bool,
    ) -> Result<Job, RunSkip> {
        let state: tauri::State<'_, AppHandleState> = app.state();
        let (cfg, project) = {
            let store = state.config_store.lock().map_err(|_| RunSkip::Disabled)?;
            let cfg = super::config_for_project(&store, slug);
            let project = store
                .effective_project(slug)
                .ok()
                .flatten()
                .ok_or(RunSkip::UnknownProject)?;
            (cfg, project)
        };
        if !cfg.enabled {
            return Err(RunSkip::Disabled);
        }
        let ledger = self.ledger(slug);
        if !manual {
            if cfg.research != Autonomy::Auto {
                return Err(RunSkip::Disabled);
            }
            if ledger.paused || cfg.paused {
                return Err(RunSkip::Paused);
            }
            if runs_today(&ledger, true) >= cfg.daily_strong_cap as usize {
                return Err(RunSkip::DailyCap);
            }
        }
        let harness = resolve_strong_harness(&cfg, project.agent_defaults.default)
            .ok_or(RunSkip::NoHarness)?;
        let root = project.root_path.clone();
        let root_str = root.to_string_lossy();
        let prompt = match what {
            Research::Item(id) => {
                let item = ledger
                    .items
                    .iter()
                    .find(|i| &i.id == id && i.status.is_live())
                    .ok_or(RunSkip::NothingNew)?;
                let mut brief = build_research_prompt(&project.name, &root_str, item);
                brief.push_str(&raum_core::doppel::lessons_section(&ledger));
                brief.push_str(&raum_core::doppel::playbook_section(&read_playbook(&root)));
                brief
            }
            Research::Ideas => {
                let mut brief = build_ideas_prompt(&project.name, &root_str, &ledger);
                brief.push_str(&raum_core::doppel::playbook_section(&read_playbook(&root)));
                brief
            }
        };
        let scratch = self.run_dir(slug);
        let spec = headless_spec(
            harness,
            HeadlessMode::Research,
            cfg.strong
                .model_override()
                .or_else(|| harness_for(harness)?.default_model(ModelTier::Strong))
                .as_ref(),
            RESEARCH_SYSTEM_PROMPT,
            &prompt,
            &root,
            &scratch,
        )
        .ok_or(RunSkip::NoHarness)?;
        Ok(Job {
            harness,
            spec,
            scratch,
        })
    }
}

impl Default for DoppelService {
    fn default() -> Self {
        Self::new()
    }
}

/// One headless child process.
#[derive(Debug)]
struct Job {
    harness: AgentKind,
    spec: HeadlessSpec,
    scratch: PathBuf,
}

#[derive(Debug)]
struct RunPlan {
    job: Job,
    max_open: usize,
    journal_cursor: u64,
    /// The look is shown text written outside the project.
    outside_input: bool,
    /// Keys of the watch reports this look is shown.
    fact_keys: Vec<String>,
    research: Autonomy,
    fix: Autonomy,
    observe: Autonomy,
    /// Stage each custom watch and routine declared, for the cards it adds.
    source_stages: std::collections::BTreeMap<String, raum_core::doppel::Stage>,
}

#[derive(Debug, Default)]
struct Outcome {
    added: Vec<(String, String)>,
    escalation: Option<raum_core::doppel::Escalation>,
    reply: Option<String>,
    error: Option<String>,
}

/// Take what is not the project ledger's business out of a triage answer:
///
/// * `rule` ops with `mode = "global"` (only honoured in a turn the user
///   started) are written to `config.toml` instead;
/// * `add` ops from a watch that is switched off everywhere are dropped.
fn apply_global_ops(state: &AppHandleState, ops: &mut DoppelOps, chat: bool) {
    let Ok(store) = state.config_store.lock() else {
        return;
    };
    let Ok(mut cfg) = store.read_config() else {
        return;
    };
    let mut changed = false;
    ops.ops.retain(|op| {
        let kind = op.op.trim().to_ascii_lowercase();
        let global = op
            .mode
            .as_deref()
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("global"));
        if kind == "rule" && global {
            if chat {
                changed |= cfg
                    .doppel
                    .add_global_rule(op.note.as_deref().unwrap_or_default(), op.watch.as_deref());
            }
            return false;
        }
        !(kind == "add"
            && op
                .watch
                .as_deref()
                .is_some_and(|w| cfg.doppel.is_muted(w.trim())))
    });
    if changed {
        if let Err(e) = store.write_config(&cfg) {
            warn!(error = %e, "doppel: writing a global instruction failed");
        }
    }
}

fn study_summary(learned: u32, proposed: &[String], observe_auto: bool) -> String {
    let noted = format!(
        "I went through this project's sessions and infrastructure files and noted {learned} \
         thing{} about how it is run (see \"What it knows\").",
        if learned == 1 { "" } else { "s" }
    );
    if proposed.is_empty() {
        return noted;
    }
    let list = proposed.join(", ");
    if observe_auto {
        format!("{noted} I now run {list} on every heartbeat to keep an eye on it.")
    } else {
        format!(
            "{noted} To keep an eye on it I would like to run {list} on every heartbeat — \
             read-only. Allow them under \"What it knows\"."
        )
    }
}

/// Directories searched for manifests: the root, its immediate children, and
/// the children of the usual monorepo folders.
fn manifest_dirs(root: &Path) -> Vec<(PathBuf, String)> {
    const SKIP: &[&str] = &[
        "node_modules",
        "target",
        "dist",
        "build",
        "vendor",
        ".git",
        ".raum",
    ];
    let children = |dir: &Path, prefix: &str| -> Vec<(PathBuf, String)> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                (!name.starts_with('.') && !SKIP.contains(&name.as_str()))
                    .then(|| (e.path(), format!("{prefix}{name}")))
            })
            .collect()
    };
    let mut dirs = vec![(root.to_path_buf(), String::new())];
    let top = children(root, "");
    for (path, name) in &top {
        if matches!(
            name.as_str(),
            "crates" | "packages" | "apps" | "services" | "libs"
        ) {
            dirs.extend(children(path, &format!("{name}/")));
        }
    }
    dirs.extend(top);
    dirs.truncate(60);
    dirs
}

/// The project's direct dependencies, each with how many source files use
/// it. Reads manifests and lockfiles and runs `git grep` once per
/// dependency; blocking.
fn rank_dependencies(root: &Path) -> Vec<RankedDep> {
    let read = |path: PathBuf| std::fs::read_to_string(path).ok();
    let mut found: Vec<Dep> = Vec::new();
    let mut locks = std::collections::BTreeMap::new();
    for (dir, rel) in manifest_dirs(root) {
        if let Some(text) = read(dir.join("package.json")) {
            found.extend(parse_package_json(&text, &rel));
        }
        if let Some(text) = read(dir.join("Cargo.toml")) {
            found.extend(parse_cargo_toml(&text, &rel));
        }
        if let Some(text) = read(dir.join("pyproject.toml")) {
            found.extend(parse_pyproject(&text, &rel));
        }
        if let Some(text) = read(dir.join("requirements.txt")) {
            found.extend(parse_requirements(&text, &rel));
        }
        if let Some(text) = read(dir.join("go.mod")) {
            found.extend(parse_go_mod(&text, &rel));
        }
        if let Some(text) = read(dir.join("Cargo.lock")) {
            for (name, version) in parse_cargo_lock(&text) {
                locks.entry((Ecosystem::Cargo, name)).or_insert(version);
            }
        }
        for (file, parse) in [
            ("package-lock.json", parse_package_lock as fn(&str) -> _),
            ("bun.lock", parse_bun_lock),
        ] {
            if let Some(text) = read(dir.join(file)) {
                for (name, version) in parse(&text) {
                    locks.entry((Ecosystem::Npm, name)).or_insert(version);
                }
            }
        }
    }
    resolve(found, &locks)
        .into_iter()
        .take(200)
        .map(|dep| {
            let files = git_grep(root, &dep.import_needles(), &["-l"])
                .lines()
                .count() as u32;
            RankedDep { dep, files }
        })
        .collect()
}

/// `git grep -F` for any of `needles` in tracked source files (manifests
/// and lockfiles excluded).
fn git_grep(root: &Path, needles: &[String], flags: &[&str]) -> String {
    let mut args: Vec<&str> = vec!["grep", "-I", "-F"];
    args.extend(flags);
    for needle in needles {
        args.extend(["-e", needle.as_str()]);
    }
    args.extend([
        "--",
        ".",
        ":(exclude)*.lock",
        ":(exclude)*lock.json",
        ":(exclude)*.toml",
        ":(exclude)*package.json",
        ":(exclude)*go.sum",
        ":(exclude)*.md",
    ]);
    git(root, &args)
}

/// A few `path:line: text` lines showing how the project uses a dependency.
fn usage_excerpts(root: &Path, needles: &[String]) -> String {
    git_grep(root, needles, &["-n"])
        .lines()
        .take(30)
        .map(|line| line.chars().take(220).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

/// When a session of this project was last used, from raum's own session
/// records. `0` when there are none.
fn last_session_activity<R: Runtime>(app: &AppHandle<R>, slug: &str) -> u64 {
    let state: tauri::State<'_, AppHandleState> = app.state();
    let Ok(store) = state.config_store.lock() else {
        return 0;
    };
    store
        .read_sessions()
        .map(|s| s.sessions)
        .unwrap_or_default()
        .iter()
        .filter(|s| s.project_slug.as_deref() == Some(slug) && s.kind != AgentKind::Shell)
        .filter_map(|s| s.last_prompt_at_unix_ms.max(s.last_state_at_unix_ms))
        .max()
        .unwrap_or(0)
}

/// What one probe run produced.
struct ProbeResult {
    exit: Option<i32>,
    digest: String,
    output: String,
}

/// Run one allowed probe: re-validated, as an argv (never a shell), bounded
/// in time and output. Lines that look like credentials are dropped before
/// anything is stored or shown to a model.
async fn run_probe(root: &Path, probe: &Probe) -> Option<ProbeResult> {
    let argv = validate_probe(&probe.command).ok()?;
    // The same runner as custom watches: argv, scrubbed env, 20 s, capped
    // and redacted output.
    let (exit, output) = watch::run_readonly(root, &argv).await.ok()?;
    let digest = output_digest(exit, &output);
    Some(ProbeResult {
        exit,
        digest,
        output,
    })
}

/// Line count of a regular file under a size worth counting; `None` when
/// it does not exist. A directory counts as one line: pointing at one is
/// fine, a line number into it is not.
fn file_lines(path: &Path) -> Option<usize> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.is_dir() {
        return Some(1);
    }
    if meta.len() > 8 * 1024 * 1024 {
        return Some(usize::MAX);
    }
    let text = std::fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&text).lines().count().max(1))
}

/// The project's `DOPPEL.md` (root, then `.raum/`), or nothing.
fn read_playbook(root: &Path) -> String {
    [
        root.join(raum_core::doppel::PLAYBOOK_FILE),
        root.join(".raum").join(raum_core::doppel::PLAYBOOK_FILE),
    ]
    .iter()
    .find_map(|path| {
        let meta = std::fs::metadata(path).ok()?;
        (meta.is_file() && meta.len() <= 256 * 1024)
            .then(|| std::fs::read_to_string(path).ok())
            .flatten()
    })
    .unwrap_or_default()
}

/// One line for the thread about what happened to a fix's pull request.
fn fix_pr_line(
    item: &raum_core::doppel::DoppelItem,
    event: raum_core::doppel::FixPrEvent,
) -> String {
    use raum_core::doppel::FixPrEvent as E;
    let number = item.pr.as_ref().map_or(0, |pr| pr.number);
    let title = &item.title;
    match event {
        E::Opened => format!("Opened pull request #{number} for: {title}"),
        E::Merged => format!("Handled: {title} — pull request #{number} was merged."),
        E::Closed => format!("Pull request #{number} for “{title}” was closed without merging."),
        E::ChecksFailed => format!("Pull request #{number} for “{title}” has failing checks."),
        E::ChecksPassed => format!("Pull request #{number} for “{title}” is green."),
    }
}

/// The harness Doppel's own runs use in this project.
fn observer_harness<R: Runtime>(
    app: &AppHandle<R>,
    slug: &str,
    cfg: &DoppelConfig,
) -> Option<AgentKind> {
    let state: tauri::State<'_, AppHandleState> = app.state();
    let default = state
        .config_store
        .lock()
        .ok()
        .and_then(|store| store.read_project(slug).ok().flatten())
        .and_then(|p| p.agent_defaults.default);
    resolve_observer_harness(cfg, default)
}

/// What a session Doppel started has used so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DispatchUse {
    /// Prompt tokens, cached and uncached.
    input: u64,
    output: u64,
    /// List-price cost in millionths of a dollar; 0 = not priced.
    cost_micros: u64,
}

/// Usage of the harness session behind `session`, priced with the user's
/// own price overrides — the same numbers the usage readout shows for it.
fn session_tokens<R: Runtime>(
    app: &AppHandle<R>,
    slug: &str,
    session: &TrackedSession,
) -> Option<DispatchUse> {
    let state: tauri::State<'_, AppHandleState> = app.state();
    let (cwd, prices) = {
        let store = state.config_store.lock().ok()?;
        let cwd = match &session.worktree_id {
            Some(path) if !path.is_empty() => PathBuf::from(path),
            _ => store.read_project(slug).ok()??.root_path,
        };
        let cfg = store.read_config().unwrap_or_default();
        (
            cwd,
            raum_core::usage::PriceTable::with_overrides(&cfg.usage.prices),
        )
    };
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let totals = raum_core::usage::session_usage_priced(
        session.kind,
        &cwd,
        &home,
        session.harness_session_id.as_deref()?,
        &prices,
    )?;
    Some(DispatchUse {
        input: totals.input_tokens + totals.cache_read_tokens + totals.cache_write_tokens,
        output: totals.output_tokens,
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        cost_micros: (totals.cost_usd.max(0.0) * 1e6).round() as u64,
    })
}

/// A background triage look — what the look gap and the look budget are
/// about. Studies, research scouts, stronger-agent runs and looks the user
/// asked for are not.
fn is_look(run: &RunRecord) -> bool {
    !run.strong && !run.scout && !run.study && !run.manual
}

fn runs_today(ledger: &Ledger, strong: bool) -> usize {
    let since = now_ms().saturating_sub(DAY_MS);
    ledger
        .runs
        .iter()
        .filter(|r| r.at_ms >= since && if strong { r.strong } else { is_look(r) })
        .count()
}

fn skip_text(skip: RunSkip) -> &'static str {
    match skip {
        RunSkip::Disabled => "Doppel is off",
        RunSkip::Paused => "paused for this project",
        RunSkip::AlreadyRunning => "still busy",
        RunSkip::NothingNew => "nothing to look at",
        RunSkip::DailyCap => "daily budget used up",
        RunSkip::NoHarness => "no harness installed",
        RunSkip::UnknownProject => "unknown project",
        RunSkip::PlanNearlyUsed => "your plan is nearly used up",
    }
}

/// Per-run scratch directories live under this name in a project's
/// Doppel directory.
const RUNS_DIR: &str = "runs";

/// Spawn the harness, feed it, wait (bounded). Returns stdout and the
/// content of the last-message file, when the harness writes one. A
/// per-run scratch directory is removed afterwards, whatever happened.
async fn execute(job: &Job, timeout: Duration) -> Result<(String, Option<String>), String> {
    let out = execute_in(job, timeout).await;
    let per_run = job
        .scratch
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == RUNS_DIR);
    if per_run {
        let _ = tokio::fs::remove_dir_all(&job.scratch).await;
    }
    out
}

async fn execute_in(job: &Job, timeout: Duration) -> Result<(String, Option<String>), String> {
    let spec = &job.spec;
    tokio::fs::create_dir_all(&job.scratch)
        .await
        .map_err(|e| format!("create doppel dir: {e}"))?;
    for (path, contents) in &spec.files {
        tokio::fs::write(path, contents)
            .await
            .map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    if let Some(out) = &spec.last_message_file {
        let _ = tokio::fs::remove_file(out).await;
    }
    let program = which::which(spec.program).map_err(|_| format!("{} not found", spec.program))?;
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(&spec.args)
        .current_dir(&spec.cwd)
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .env("RAUM_DOPPEL", "1")
        .stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for var in SCRUBBED_ENV {
        cmd.env_remove(var);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", spec.program))?;
    // Feed the prompt from its own task: a harness that stalls before
    // draining stdin (startup prompt, blocked on its own output) must not
    // hold this function past the timeout below. Dropping `stdin` at the end
    // of the task closes the pipe so the harness sees EOF.
    if let (Some(input), Some(mut stdin)) = (spec.stdin.clone(), child.stdin.take()) {
        tokio::spawn(async move {
            let _ = stdin.write_all(input.as_bytes()).await;
        });
    }
    // `kill_on_drop` reaps the child when the timeout drops the future.
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| format!("timed out after {}s", timeout.as_secs()))?
        .map_err(|e| format!("wait: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let last_message = match &spec.last_message_file {
        Some(path) => tokio::fs::read_to_string(path).await.ok(),
        None => None,
    };
    if !output.status.success() && stdout.trim().is_empty() && last_message.is_none() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("no output");
        return Err(format!(
            "{} exited with {}: {detail}",
            spec.program,
            output
                .status
                .code()
                .map_or("signal".to_string(), |c| c.to_string()),
        )
        .chars()
        .take(300)
        .collect());
    }
    Ok((stdout, last_message))
}

fn emit_changed<R: Runtime>(app: &AppHandle<R>, slug: &str) {
    if let Err(e) = app.emit(DOPPEL_CHANGED_EVENT, DoppelChanged { project_slug: slug }) {
        warn!(error = %e, "doppel-changed emit failed");
    }
}

/// The doppel config in force for the session's project and the tracked row
/// for `session_id`, or `None` when doppel is off (everywhere or for that
/// project) or the session is unknown / a plain shell.
fn enabled_session<R: Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
) -> Option<(DoppelConfig, TrackedSession)> {
    let state: tauri::State<'_, AppHandleState> = app.state();
    let store = state.config_store.lock().ok()?;
    if !store.read_config().ok()?.doppel.enabled {
        return None;
    }
    let session = store
        .read_sessions()
        .ok()?
        .sessions
        .into_iter()
        .find(|s| s.session_id == session_id && s.kind != AgentKind::Shell)?;
    let cfg = match session.project_slug.as_deref() {
        Some(slug) => super::config_for_project(&store, slug),
        None => store.read_config().ok()?.doppel,
    };
    cfg.enabled.then_some((cfg, session))
}

/// Tail of the session's closing message, read from the harness's own
/// transcript. Where agents admit what they skipped.
fn final_message<R: Runtime>(
    app: &AppHandle<R>,
    slug: &str,
    session: &TrackedSession,
) -> Option<String> {
    let cwd = match &session.worktree_id {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => {
            let state: tauri::State<'_, AppHandleState> = app.state();
            let store = state.config_store.lock().ok()?;
            store.read_project(slug).ok()??.root_path
        }
    };
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    let text = read_last_assistant_message(
        session.kind,
        &cwd,
        &home,
        session.harness_session_id.as_deref(),
    )?;
    // Keep the END: conclusions and caveats close a message.
    let chars: Vec<char> = text.chars().collect();
    let start = chars.len().saturating_sub(FINAL_MESSAGE_CHARS);
    let tail: String = chars[start..].iter().collect();
    Some(if start > 0 {
        format!("[…] {tail}")
    } else {
        tail
    })
}

fn active_session(s: &TrackedSession) -> ActiveSession {
    let state = match s.last_state {
        Some(AgentState::Working) => "working",
        Some(AgentState::Waiting) => "waiting on the user",
        Some(AgentState::Completed) => "finished its last turn",
        Some(AgentState::Errored) => "errored",
        Some(AgentState::Idle) | None => "idle",
    };
    ActiveSession {
        id: s.session_id.clone(),
        harness: s.kind,
        worktree: s.worktree_id.clone().filter(|w| !w.is_empty()),
        state: state.to_string(),
        last_prompt: s.last_prompt_text.clone(),
    }
}

/// Observer harness: the pinned one, else the project's default harness,
/// else the first installed in raum's stable order. A pinned or default
/// harness that is not installed falls through rather than failing the run.
pub fn resolve_observer_harness(
    cfg: &DoppelConfig,
    project_default: Option<AgentKind>,
) -> Option<AgentKind> {
    resolve_harness_with(cfg.harness, project_default, |kind| {
        which::which(kind.binary_name()).is_ok()
    })
}

/// Harness of the stronger agent: `[doppel.strong] harness` when installed,
/// else whatever triage runs on.
pub fn resolve_strong_harness(
    cfg: &DoppelConfig,
    project_default: Option<AgentKind>,
) -> Option<AgentKind> {
    cfg.strong
        .harness
        .filter(|k| harness_for(*k).is_some() && which::which(k.binary_name()).is_ok())
        .or_else(|| resolve_observer_harness(cfg, project_default))
}

/// The pinned harness, else the project's default, else the registry's
/// order — the first one Doppel can run on and that is installed.
fn resolve_harness_with(
    pinned: Option<AgentKind>,
    project_default: Option<AgentKind>,
    installed: impl Fn(AgentKind) -> bool,
) -> Option<AgentKind> {
    [pinned, project_default]
        .into_iter()
        .flatten()
        .chain(HARNESSES.iter().map(|h| h.kind()))
        .find(|k| harness_for(*k).is_some() && installed(*k))
}

/// Branch / status / recent-commit facts for the project root and its
/// worktrees. Best-effort: any failing command contributes nothing.
fn git_facts(root: &Path) -> String {
    let mut out = String::new();
    let worktrees = git(root, &["worktree", "list"]);
    if !worktrees.is_empty() {
        out.push_str("## worktrees\n");
        out.push_str(&head_lines(&worktrees, 12));
    }
    let status = git(root, &["status", "--short", "--branch"]);
    if !status.is_empty() {
        out.push_str("\n## status (project root)\n");
        out.push_str(&head_lines(&status, 40));
    }
    let log = git(
        root,
        &[
            "log",
            "--all",
            "--since=3.days",
            "-n",
            "20",
            "--pretty=format:%h %ad %d %s",
            "--date=relative",
        ],
    );
    if !log.is_empty() {
        out.push_str("\n## recent commits (all branches)\n");
        out.push_str(&head_lines(&log, 20));
    }
    out
}

fn git(cwd: &Path, args: &[&str]) -> String {
    // `output()` on a helper thread: it drains the pipes (a large `status`
    // would otherwise block the child) and the receive bounds the wait. A
    // git that outlives the timeout finishes on its own; its output is
    // simply not used.
    let (tx, rx) = std::sync::mpsc::channel();
    let mut cmd = std::process::Command::new("git");
    cmd.args(args).current_dir(cwd).stdin(Stdio::null());
    std::thread::spawn(move || {
        let _ = tx.send(cmd.output());
    });
    match rx.recv_timeout(GIT_TIMEOUT) {
        Ok(Ok(out)) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
        _ => String::new(),
    }
}

fn head_lines(s: &str, max: usize) -> String {
    let mut out: String = s.lines().take(max).collect::<Vec<_>>().join("\n");
    if s.lines().count() > max {
        out.push_str("\n[…]");
    }
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_resolution_prefers_pinned_then_project_default_then_order() {
        let all = |_: AgentKind| true;
        assert_eq!(
            resolve_harness_with(Some(AgentKind::Codex), Some(AgentKind::OpenCode), all),
            Some(AgentKind::Codex)
        );
        assert_eq!(
            resolve_harness_with(None, Some(AgentKind::OpenCode), all),
            Some(AgentKind::OpenCode)
        );
        assert_eq!(
            resolve_harness_with(None, None, all),
            Some(AgentKind::ClaudeCode)
        );
    }

    #[test]
    fn harness_resolution_skips_uninstalled_and_shell() {
        let only_codex = |k: AgentKind| k == AgentKind::Codex;
        assert_eq!(
            resolve_harness_with(
                Some(AgentKind::ClaudeCode),
                Some(AgentKind::Shell),
                only_codex
            ),
            Some(AgentKind::Codex)
        );
        assert_eq!(resolve_harness_with(None, None, |_| false), None);
        assert_eq!(
            resolve_harness_with(Some(AgentKind::Shell), None, |_| true),
            Some(AgentKind::ClaudeCode)
        );
    }

    #[test]
    fn mutate_persists_only_on_change_and_serialises_access() {
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        assert!(!svc.mutate("p", |_, _| false));
        assert!(svc.mutate("p", |l, _| {
            l.paused = true;
            true
        }));
        assert!(svc.ledger("p").paused);
    }

    /// Live round trip against a real harness CLI: one triage turn that has
    /// to turn an agent's admission into an item, then one chat turn that
    /// has to turn "stop flagging Dependabot PRs" into a standing
    /// instruction. Spends about a cent, so it is opt-in:
    /// `RAUM_DOPPEL_LIVE=claude-code|codex|opencode cargo test -p raum doppel -- --ignored`.
    /// `RAUM_DOPPEL_MODEL` (and `RAUM_DOPPEL_EFFORT`) pin the model; OpenCode
    /// has no cheap default of its own and needs one.
    #[tokio::test]
    #[ignore = "runs a real harness; set RAUM_DOPPEL_LIVE"]
    async fn live_triage_round_trip() {
        let Ok(kind) = std::env::var("RAUM_DOPPEL_LIVE").map(|k| live_kind(&k)) else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let scratch = dir.path().join("scratch");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("retry.rs"),
            "pub fn backoff(n: u32) -> u32 { n * 2 }\n",
        )
        .unwrap();
        let root = repo.to_string_lossy().into_owned();
        let model = live_model(kind);
        let triage = |prompt: String| {
            let spec = headless_spec(
                kind,
                HeadlessMode::Triage {
                    schema: &ops_schema(),
                },
                model.as_ref(),
                SYSTEM_PROMPT,
                &prompt,
                &repo,
                &scratch,
            )
            .unwrap();
            Job {
                harness: kind,
                spec,
                scratch: scratch.clone(),
            }
        };
        let context =
            |ledger: &Ledger, journal: &[JournalEntry], thread: &[ThreadMessage], chat: bool| {
                build_prompt(&ObserverContext {
                    project_name: "demo",
                    project_root: &root,
                    ledger,
                    sessions: &[],
                    journal,
                    git: "## main\n M retry.rs",
                    max_open: 5,
                    can_read_repo: harness_for(kind).is_some_and(|h| h.capabilities().reads_repo),
                    global_instructions: &[],
                    thread,
                    chat,
                    may_research: true,
                    may_fix: false,
                    now_ms: now_ms(),
                    playbook: "",
                })
            };

        // 1. Background look.
        let mut ledger = Ledger::default();
        let journal = [JournalEntry {
            seq: 1,
            kind: JournalKind::Completed,
            session: "raum-claude-1".into(),
            text: "Implemented exponential backoff in retry.rs. I did NOT add any tests for \
                   it and did not run the existing suite — that still needs doing."
                .into(),
            ..JournalEntry::default()
        }];
        let job = triage(context(&ledger, &journal, &[], false));
        let (stdout, last) = execute(&job, RUN_TIMEOUT).await.expect("triage run");
        let out = HeadlessOutput::parse(kind, &stdout, last.as_deref()).expect("triage output");
        let report = ledger.apply_ops(&out.ops, LedgerLimits::default(), now_ms());
        eprintln!(
            "look: model {:?} · usage {:?} · events {:?}\n{report:?}\n{:#?}",
            job.spec.model,
            out.usage,
            run_digest(&stdout),
            ledger.items
        );
        assert!(
            (1..=2).contains(&report.added),
            "the admitted missing tests should surface as an item"
        );

        // 2. Chat turn.
        let said = "please stop flagging dependabot PRs, I handle those myself";
        let thread = [ThreadMessage {
            seq: 1,
            role: ThreadRole::User,
            text: said.into(),
            ..ThreadMessage::default()
        }];
        let journal = [JournalEntry {
            seq: 2,
            kind: JournalKind::UserMessage,
            text: said.into(),
            ..JournalEntry::default()
        }];
        let job = triage(context(&ledger, &journal, &thread, true));
        let (stdout, last) = execute(&job, RUN_TIMEOUT).await.expect("chat run");
        let out = HeadlessOutput::parse(kind, &stdout, last.as_deref()).expect("chat output");
        let limits = LedgerLimits {
            allow_rules: true,
            ..LedgerLimits::default()
        };
        let report = ledger.apply_ops(&out.ops, limits, now_ms());
        eprintln!(
            "chat: reply={:?} {report:?}\n{:#?}",
            out.ops.reply, ledger.rules
        );
        assert!(out.ops.reply.is_some_and(|r| !r.trim().is_empty()));
        assert!(ledger.is_muted(WATCH_DEPENDABOT_PRS));
    }

    #[test]
    fn learning_is_persisted_and_announced_in_the_thread() {
        use raum_core::doppel::{DismissReason, DoppelOp};
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        let limits = LedgerLimits {
            max_open: 10,
            ..LedgerLimits::default()
        };
        for n in 0..3 {
            svc.mutate("p", |ledger, now| {
                let ops = DoppelOps {
                    ops: vec![DoppelOp {
                        op: "add".into(),
                        title: Some(format!("Idea {n}")),
                        why: Some("w".into()),
                        evidence: Some(vec!["README.md:1".into()]),
                        watch: Some(WATCH_IDEAS.into()),
                        ..DoppelOp::default()
                    }],
                    ..DoppelOps::default()
                };
                ledger.apply_ops(&ops, limits, now + n).changed()
            });
        }
        let ids: Vec<String> = svc.ledger("p").items.iter().map(|i| i.id.clone()).collect();
        assert_eq!(ids.len(), 3);
        assert!(svc.thread("p", 10).is_empty());
        for id in &ids {
            svc.mutate("p", |ledger, now| {
                ledger.dismiss(id, DismissReason::NotWanted, now)
            });
        }
        let ledger = svc.ledger("p");
        assert!(ledger.is_muted(WATCH_IDEAS));
        assert!(ledger.rules[0].learned);
        assert_eq!(ledger.memory.len(), 3);
        let thread = svc.thread("p", 10);
        assert_eq!(thread.len(), 1, "said once, not once per mutation");
        assert_eq!(thread[0].role, ThreadRole::Doppel);
        assert!(
            thread[0]
                .text
                .starts_with("Stopped raising improvement ideas")
        );
        // A later, unrelated mutation does not announce it again.
        svc.mutate("p", |ledger, _| {
            ledger.paused = true;
            true
        });
        assert_eq!(svc.thread("p", 10).len(), 1);
    }

    #[test]
    fn study_summary_says_what_was_learned_and_asks_before_observing() {
        assert!(study_summary(1, &[], false).contains("noted 1 thing about"));
        let ask = study_summary(3, &["`fly status -a web`".to_string()], false);
        assert!(ask.contains("noted 3 things"));
        assert!(ask.contains("I would like to run `fly status -a web`"));
        let auto = study_summary(2, &["`a`".to_string(), "`b`".to_string()], true);
        assert!(auto.contains("I now run `a`, `b` on every heartbeat"));
    }

    #[tokio::test]
    async fn a_probe_runs_as_argv_and_refuses_what_fails_validation() {
        let dir = tempfile::tempdir().unwrap();
        let probe = |command: &str| Probe {
            command: command.into(),
            ..Probe::default()
        };
        // Not an allowed program / not read-only → never spawned.
        assert!(run_probe(dir.path(), &probe("rm -rf /")).await.is_none());
        assert!(
            run_probe(dir.path(), &probe("gh pr merge 1"))
                .await
                .is_none()
        );
        // `curl` exists everywhere raum runs; an unroutable address fails
        // fast and proves the argv path, the exit code and the digest.
        let result = run_probe(
            dir.path(),
            &probe("curl -sS -m 2 http://127.0.0.1:9/healthz"),
        )
        .await
        .expect("curl is installed");
        assert_ne!(result.exit, Some(0));
        assert_eq!(result.digest.len(), 16);
    }

    /// Live reflection over a made-up but realistic history: three acted-on
    /// backend reliability reports, three turned-down frontend refactors,
    /// one wrong report and a correction the developer keeps repeating.
    /// `RAUM_DOPPEL_REFLECT=1 cargo test -p raum doppel -- --ignored`.
    #[tokio::test]
    #[ignore = "runs a real harness; set RAUM_DOPPEL_REFLECT"]
    async fn live_reflection_writes_lessons() {
        if std::env::var("RAUM_DOPPEL_REFLECT").is_err() {
            return;
        }
        use raum_core::doppel::{Reported, Response};
        let now = now_ms();
        let reported = |n: u64, category: &str, title: &str, response| Reported {
            id: format!("m{n}"),
            title: title.into(),
            category: category.into(),
            response,
            at_ms: now - n * 3_600_000,
            ..Reported::default()
        };
        let mut ledger = Ledger {
            memory: vec![
                reported(
                    1,
                    "sessions",
                    "Run the migration tests the agent skipped",
                    Response::Acted,
                ),
                reported(
                    2,
                    "ci",
                    "Fix the flaky retry test in the queue worker",
                    Response::Acted,
                ),
                reported(
                    3,
                    "sessions",
                    "Add a timeout to the payment webhook handler",
                    Response::Acted,
                ),
                reported(
                    4,
                    "ideas",
                    "Split the settings page into smaller components",
                    Response::Rejected,
                ),
                reported(
                    5,
                    "ideas",
                    "Migrate the sidebar to CSS grid",
                    Response::Rejected,
                ),
                reported(
                    6,
                    "ideas",
                    "Rename frontend store files for consistency",
                    Response::Rejected,
                ),
                reported(
                    7,
                    "sessions",
                    "The cache key ignores the tenant id",
                    Response::Wrong,
                ),
            ],
            ..Ledger::default()
        };
        let prompt_entry = |n: u64, text: &str| JournalEntry {
            seq: n,
            kind: JournalKind::Prompt,
            text: text.into(),
            ..JournalEntry::default()
        };
        let prompts = [
            prompt_entry(1, "add retry to the queue worker"),
            prompt_entry(2, "no, don't use npm here, this repo uses bun"),
            prompt_entry(
                3,
                "fix the webhook timeout. and use bun not npm to run the tests",
            ),
            prompt_entry(4, "again: bun, not npm. please run bun test"),
        ];
        let said = [ThreadMessage {
            role: ThreadRole::User,
            text: "I mostly care about things that can break production".into(),
            seq: 1,
            at_ms: now,
            item_id: None,
        }];
        let prompt = build_reflect_prompt("shop-api", &ledger, &said, &prompts, now);
        let scratch = tempfile::tempdir().unwrap();
        let kind = AgentKind::ClaudeCode;
        let spec = headless_spec(
            kind,
            HeadlessMode::Triage {
                schema: &ops_schema(),
            },
            default_observer_model(kind).as_ref(),
            SYSTEM_PROMPT,
            &prompt,
            scratch.path(),
            scratch.path(),
        )
        .unwrap();
        let job = Job {
            harness: kind,
            spec,
            scratch: scratch.path().to_path_buf(),
        };
        let (stdout, last) = execute(&job, RUN_TIMEOUT).await.expect("reflection run");
        let out = HeadlessOutput::parse(kind, &stdout, last.as_deref()).expect("reflection output");
        let limits = LedgerLimits {
            allow_lessons: true,
            ..LedgerLimits::default()
        };
        let report = ledger.apply_ops(&out.ops, limits, now);
        eprintln!(
            "usage: {:?}\nreport: {report:?}\nlessons: {:#?}\nitems: {:#?}",
            RunUsage::parse(kind, &stdout),
            ledger.lessons,
            ledger
                .items
                .iter()
                .map(|i| (&i.title, &i.why))
                .collect::<Vec<_>>()
        );
        assert!(
            !ledger.lessons.is_empty(),
            "a clear pattern yields a lesson"
        );
        assert!(ledger.lessons.len() <= 6, "and not a pile of them");
    }

    /// Live study of a real project directory: reads its real Claude Code
    /// session history and infra files and asks the triage model what it
    /// learned. `RAUM_DOPPEL_STUDY=/path/to/project cargo test -p raum doppel -- --ignored`.
    #[tokio::test]
    #[ignore = "runs a real harness; set RAUM_DOPPEL_STUDY"]
    async fn live_study_of_a_real_project() {
        let Ok(root) = std::env::var("RAUM_DOPPEL_STUDY") else {
            return;
        };
        let root = PathBuf::from(root);
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let ran = project_shell_commands(std::slice::from_ref(&root), &home, STUDY_TRANSCRIPTS);
        let ops = ops_commands(&ran, STUDY_COMMANDS);
        let infra: Vec<String> = INFRA_FILES
            .iter()
            .filter(|f| root.join(f.trim_end_matches('/')).exists())
            .map(ToString::to_string)
            .collect();
        eprintln!(
            "commands seen: {} · ops commands: {ops:#?}\ninfra: {infra:?}",
            ran.len()
        );
        let mut ledger = Ledger::default();
        let prompt = build_study_prompt(
            "project",
            &root.to_string_lossy(),
            &ledger,
            &ops,
            &infra,
            true,
        );
        let scratch = tempfile::tempdir().unwrap();
        let kind = AgentKind::ClaudeCode;
        let spec = headless_spec(
            kind,
            HeadlessMode::Triage {
                schema: &ops_schema(),
            },
            default_observer_model(kind).as_ref(),
            SYSTEM_PROMPT,
            &prompt,
            &root,
            scratch.path(),
        )
        .unwrap();
        let job = Job {
            harness: kind,
            spec,
            scratch: scratch.path().to_path_buf(),
        };
        let (stdout, last) = execute(&job, RUN_TIMEOUT).await.expect("study run");
        let out = HeadlessOutput::parse(kind, &stdout, last.as_deref()).expect("study output");
        let report = ledger.apply_ops(&out.ops, LedgerLimits::default(), now_ms());
        eprintln!(
            "usage: {:?}\nreport: {report:?}\nfacts: {:#?}\nprobes: {:#?}",
            out.usage, ledger.knowledge.facts, ledger.knowledge.probes
        );
    }

    #[tokio::test]
    async fn a_harness_that_never_reads_its_prompt_still_times_out() {
        // `sleep` ignores stdin; the prompt is far larger than a pipe buffer.
        let dir = tempfile::tempdir().unwrap();
        let job = Job {
            harness: AgentKind::ClaudeCode,
            scratch: dir.path().to_path_buf(),
            spec: HeadlessSpec {
                program: "sleep",
                args: vec!["30".into()],
                stdin: Some("x".repeat(2 * 1024 * 1024)),
                cwd: dir.path().to_path_buf(),
                env: Vec::new(),
                files: Vec::new(),
                last_message_file: None,
                reads_repo: false,
                model: String::new(),
            },
        };
        let started = Instant::now();
        let err = execute(&job, Duration::from_millis(300)).await.unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn dependencies_are_ranked_by_how_many_source_files_use_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sh = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(root)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        std::fs::create_dir_all(root.join("web/src")).unwrap();
        std::fs::write(
            root.join("web/package.json"),
            r#"{"dependencies":{"solid-js":"^1.9.0","left-pad":"1.0.0"}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("web/bun.lock"),
            "{\n  \"packages\": {\n    \"solid-js\": [\"solid-js@1.9.3\", \"\", {}],\n  }\n}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("web/src/a.tsx"),
            "import { Show } from \"solid-js\";\n",
        )
        .unwrap();
        std::fs::write(
            root.join("web/src/b.tsx"),
            "import { render } from 'solid-js/web';\n",
        )
        .unwrap();
        std::fs::write(root.join("Cargo.toml"), "[dependencies]\nserde = \"1\"\n").unwrap();
        std::fs::write(root.join("main.rs"), "use serde::Serialize;\n").unwrap();
        sh(&["init", "-q"]);
        sh(&["add", "-A"]);

        let ranked = rank_dependencies(root);
        let by_name = |name: &str| ranked.iter().find(|r| r.dep.name == name).unwrap();
        assert_eq!(by_name("solid-js").files, 2);
        assert_eq!(by_name("solid-js").dep.version(), "1.9.3");
        assert_eq!(by_name("solid-js").dep.dir, "web");
        assert_eq!(by_name("left-pad").files, 0, "listed but never imported");
        assert_eq!(by_name("serde").files, 1);
        let excerpts = usage_excerpts(root, &by_name("solid-js").dep.import_needles());
        assert!(excerpts.contains("web/src/a.tsx:1:import { Show }"));
    }

    /// Live scout of one real dependency of a real project.
    /// `RAUM_DOPPEL_SCOUT=/path/to/project[:package] cargo test -p raum doppel -- --ignored`;
    /// `RAUM_DOPPEL_LIVE` picks the harness (default Claude Code) and
    /// `RAUM_DOPPEL_MODEL` the model, as for the triage round trip.
    #[tokio::test]
    #[ignore = "runs a real harness online; set RAUM_DOPPEL_SCOUT"]
    async fn live_scout_of_a_real_dependency() {
        let Ok(spec) = std::env::var("RAUM_DOPPEL_SCOUT") else {
            return;
        };
        let (root, wanted) = match spec.split_once(':') {
            Some((root, name)) => (PathBuf::from(root), Some(name.to_string())),
            None => (PathBuf::from(spec), None),
        };
        let mut ranked = rank_dependencies(&root);
        ranked.sort_by_key(|r| std::cmp::Reverse(r.files));
        eprintln!(
            "top dependencies: {:?}",
            ranked
                .iter()
                .take(12)
                .map(|r| format!("{} {} ({} files)", r.dep.key(), r.dep.version(), r.files))
                .collect::<Vec<_>>()
        );
        let target = ranked
            .iter()
            .find(|r| wanted.as_deref().is_none_or(|w| r.dep.name == w))
            .expect("dependency found")
            .clone();
        let usage = usage_excerpts(&root, &target.dep.import_needles());
        let mut ledger = Ledger::default();
        let prompt = build_scout_prompt(
            "project",
            &root.to_string_lossy(),
            &ledger,
            &target.dep,
            target.files,
            &usage,
        );
        let scratch = tempfile::tempdir().unwrap();
        let kind =
            std::env::var("RAUM_DOPPEL_LIVE").map_or(AgentKind::ClaudeCode, |k| live_kind(&k));
        let spec = headless_spec(
            kind,
            HeadlessMode::Scout {
                schema: &ops_schema(),
            },
            live_model(kind).as_ref(),
            SCOUT_SYSTEM_PROMPT,
            &prompt,
            &root,
            scratch.path(),
        )
        .unwrap();
        let job = Job {
            harness: kind,
            spec,
            scratch: scratch.path().to_path_buf(),
        };
        let (stdout, last) = execute(&job, SCOUT_TIMEOUT).await.expect("scout run");
        let out = HeadlessOutput::parse(kind, &stdout, last.as_deref()).expect("scout output");
        let report = ledger.apply_ops(&out.ops, LedgerLimits::default(), now_ms());
        eprintln!(
            "scouted {} · model {:?} · usage {:?} · events {:?}\nreport: {report:?}\nitems: \
             {:#?}\nfacts: {:#?}",
            target.dep.key(),
            job.spec.model,
            out.usage,
            run_digest(&stdout),
            ledger.items,
            ledger.knowledge.facts
        );
    }

    fn live_kind(name: &str) -> AgentKind {
        match name {
            "codex" => AgentKind::Codex,
            "opencode" => AgentKind::OpenCode,
            _ => AgentKind::ClaudeCode,
        }
    }

    /// `RAUM_DOPPEL_MODEL` / `RAUM_DOPPEL_EFFORT`, else the harness's cheap
    /// default.
    fn live_model(kind: AgentKind) -> Option<raum_core::harness::ModelOverride> {
        match std::env::var("RAUM_DOPPEL_MODEL") {
            Ok(model) if !model.trim().is_empty() => Some(raum_core::harness::ModelOverride {
                model,
                effort: std::env::var("RAUM_DOPPEL_EFFORT").ok(),
            }),
            _ => default_observer_model(kind),
        }
    }

    /// Distinct event types of a run's output, with the tool or item kind:
    /// what the run actually did.
    fn run_digest(stdout: &str) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for event in stdout
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l.trim()).ok())
        {
            let kind = event.get("type").and_then(|t| t.as_str()).unwrap_or("?");
            let detail = event
                .pointer("/part/tool")
                .or_else(|| event.pointer("/item/type"))
                .and_then(|t| t.as_str());
            let entry = detail.map_or_else(|| kind.to_string(), |d| format!("{kind}:{d}"));
            if !seen.contains(&entry) {
                seen.push(entry);
            }
        }
        seen
    }

    #[tokio::test]
    async fn the_run_gets_its_env_and_never_the_pane_markers() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job {
            harness: AgentKind::OpenCode,
            scratch: dir.path().to_path_buf(),
            spec: HeadlessSpec {
                program: "sh",
                args: vec![
                    "-c".into(),
                    "printf '%s|%s|%s' \"$DOPPEL_CFG\" \"$RAUM_DOPPEL\" \"${RAUM_SESSION:-none}\""
                        .into(),
                ],
                stdin: None,
                cwd: dir.path().to_path_buf(),
                env: vec![
                    ("DOPPEL_CFG".into(), "deny-all".into()),
                    ("RAUM_SESSION".into(), "pane".into()),
                ],
                files: Vec::new(),
                last_message_file: None,
                reads_repo: false,
                model: String::new(),
            },
        };
        let (stdout, _) = execute(&job, Duration::from_secs(10)).await.unwrap();
        assert_eq!(stdout, "deny-all|1|none");
    }

    #[test]
    fn only_background_looks_count_against_the_look_budget_and_gap() {
        let run = |f: fn(&mut RunRecord)| {
            let mut r = RunRecord {
                at_ms: now_ms(),
                ..RunRecord::default()
            };
            f(&mut r);
            r
        };
        let ledger = Ledger {
            runs: vec![
                run(|_| {}),
                run(|r| r.study = true),
                run(|r| r.scout = true),
                run(|r| r.manual = true),
                run(|r| r.strong = true),
            ],
            ..Ledger::default()
        };
        assert_eq!(runs_today(&ledger, false), 1);
        assert_eq!(runs_today(&ledger, true), 1);
        assert!(!is_look(&ledger.runs[1]) && !is_look(&ledger.runs[3]));
    }

    #[test]
    fn doppel_starts_fixes_on_its_own_only_within_limits() {
        use raum_core::doppel::DoppelItem;
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        let item = |id: &str, watch: Option<&str>| DoppelItem {
            id: id.into(),
            title: id.into(),
            watch: watch.map(str::to_string),
            ..DoppelItem::default()
        };
        svc.mutate("p", |ledger, _| {
            ledger.items = vec![
                item("plain0", None),
                item("issue0", Some(WATCH_ISSUES)),
                item("plain1", None),
                // Labelled as a CI item by the model, but the look that
                // added it had read an issue.
                DoppelItem {
                    outside_input: true,
                    ..item("steered0", Some("ci"))
                },
            ];
            true
        });
        assert!(svc.may_auto_fix("p", "plain0"));
        // Text a stranger can write never becomes a fix prompt by itself.
        assert!(!svc.may_auto_fix("p", "issue0"));
        assert!(
            !svc.may_auto_fix("p", "steered0"),
            "the label is not trusted"
        );
        assert!(!svc.may_auto_fix("p", "nosuch"));

        // One fix in flight: no second one.
        svc.mutate("p", |ledger, now| {
            let first = ledger.item_mut("plain0").unwrap();
            first.dispatched = true;
            first.status = ItemStatus::Claimed;
            first.updated_at_ms = now;
            true
        });
        assert!(!svc.may_auto_fix("p", "plain1"));

        // It landed; a second one today is fine, a third is not.
        svc.mutate("p", |ledger, now| {
            ledger.item_mut("plain0").unwrap().status = ItemStatus::Landed;
            let second = ledger.item_mut("issue0").unwrap();
            second.dispatched = true;
            second.status = ItemStatus::Done;
            second.updated_at_ms = now;
            true
        });
        assert!(!svc.may_auto_fix("p", "plain1"), "two already today");
    }

    #[test]
    fn doppel_backs_off_when_the_plan_is_nearly_used() {
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        let cfg = DoppelConfig::default();
        let claude = Some(AgentKind::ClaudeCode);
        assert_eq!(svc.plan_use(claude), None);
        assert!(
            !svc.backing_off(&cfg, claude),
            "unknown usage is not a reason to stop"
        );

        let event = |used: f64| {
            format!(
                r#"{{"type":"rate_limit_event","rate_limit_info":{{"unifiedWindows":{{"seven_day":{{"utilization":{used}}}}}}}}}"#
            )
        };
        svc.note_plan_use(AgentKind::ClaudeCode, &event(0.29));
        assert_eq!(svc.plan_use(claude), Some(0.29));
        assert_eq!(svc.plan_use(Some(AgentKind::Codex)), None, "another plan");
        assert!(!svc.backing_off(&cfg, claude));
        svc.note_plan_use(AgentKind::ClaudeCode, &event(0.91));
        assert!(svc.backing_off(&cfg, claude));
        // A run that reports nothing keeps the last reading.
        svc.note_plan_use(AgentKind::ClaudeCode, "{}");
        assert_eq!(svc.plan_use(claude), Some(0.91));
        // The ceiling is the user's to set; 0 switches the back-off off.
        let never = DoppelConfig {
            plan_ceiling_percent: 0,
            ..DoppelConfig::default()
        };
        assert!(!svc.backing_off(&never, claude));
    }

    #[test]
    fn head_lines_marks_truncation() {
        assert_eq!(head_lines("a\nb\nc", 2), "a\nb\n[…]\n");
        assert_eq!(head_lines("a", 2), "a\n");
    }

    #[test]
    fn git_facts_of_a_non_repo_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(git_facts(dir.path()), "");
    }
}
