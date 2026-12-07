//! The paid step of the work kinds (plan 60 §3.0,
//! `raum_core::doppel::duty::work`): its gate, the one step in flight
//! across the app, its run and what its answer does to the duty, and the
//! developer's clicks on a duty's own ⋯ entries.
//!
//! The picker (`super::super::pick`) chooses a duty's step like any other
//! work; [`check_step`] then weighs it against the same budget as an
//! elective look (the dollar budget and the pace, the plan ceiling, the
//! project's share of the day's runs, a session working there) and the
//! kind's own caps. A step that may start takes the app's one paid step
//! ([`start_step`]) and runs in the background; it never holds the beat.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use raum_core::agent::AgentKind;
use raum_core::config::{Autonomy, DoppelConfig};
use raum_core::doppel::duty::maintain;
use raum_core::doppel::duty::work::{self, DUTY_SYSTEM_PROMPT, GateInput, Material, Tier};
use raum_core::doppel::duty::{ACTION_DONE, ACTION_DROP, Budget, Duty, Tell};
use raum_core::doppel::situation::Action;
use raum_core::doppel::{
    ActivityKind, DoppelStore, DutyFilter, DutyKind, HeadlessMode, HeadlessSpec, Ledger, ModelTier,
    RunOutcome, RunRecord, RunUsage, Selection, default_observer_model, harness_for, headless_spec,
    new_run_id, parse_answer,
};
use serde_json::Value;
use tauri::{AppHandle, Manager, Runtime};
use tracing::{debug, info, warn};

use super::super::service::{
    ActivityGuard, DoppelService, Research, file_lines, now_ms, resolve_observer_harness,
    resolve_strong_harness, run_prices, runs_today, skip_text,
};
use crate::state::AppHandleState;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// How long a cheap step may take, as long as a look.
const STEP_TIMEOUT: Duration = Duration::from_secs(180);
/// How long a stronger step may take, as long as an investigation.
const STRONG_STEP_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// What a step about a duty that is gone, or a click on one, is told.
const GONE: &str = "doppel no longer has that.";

/// What a duty step needs from outside the service: the app's state, a way
/// to say a project changed, what the activity board shows, and the run.
/// raum's app in production ([`AppStepEnv`]); canned answers in tests.
pub(in super::super) trait StepEnv: Clone + Send + Sync + 'static {
    /// Held while the step runs.
    type Busy: Send;
    fn with_state<T>(&self, f: impl FnOnce(&AppHandleState) -> T) -> T;
    fn changed(&self, slug: &str);
    fn busy(&self, svc: &DoppelService, slug: &str, detail: &str, auto: bool) -> Self::Busy;
    /// The harness a step of `tier` runs on: an installed one.
    fn harness(
        &self,
        cfg: &DoppelConfig,
        default: Option<AgentKind>,
        tier: Tier,
    ) -> Option<AgentKind>;
    /// A step asked for a fix that may start on its own: start it.
    fn auto_fix(&self, slug: &str, item_id: &str);
    /// A step asked for a fix with no place code could confirm: start the
    /// read-only investigation of `item_id` doppel may start on its own
    /// (the web unless `research_web` is off, plan 70 A7; its own gates in
    /// `plan_research`).
    fn auto_research(&self, slug: &str, item_id: &str);
    /// What the step is shown besides its duty, read by code first.
    fn material(
        &self,
        slug: &str,
        root: &Path,
        duty: &Duty,
    ) -> impl Future<Output = Result<Material, String>> + Send;
    fn run(
        &self,
        svc: &DoppelService,
        run: StepRun,
        timeout: Duration,
    ) -> impl Future<Output = StepOut> + Send;
}

/// One headless run of a step.
#[derive(Debug)]
pub(in super::super) struct StepRun {
    pub harness: AgentKind,
    pub spec: HeadlessSpec,
    pub scratch: PathBuf,
}

/// What a step's run answered, what it used and how long it took.
#[derive(Debug, Clone)]
pub(in super::super) struct StepOut {
    pub answer: Result<Value, String>,
    pub usage: RunUsage,
    pub ms: u64,
}

/// The running app.
pub(in super::super) struct AppStepEnv<R: Runtime> {
    pub app: AppHandle<R>,
}

impl<R: Runtime> Clone for AppStepEnv<R> {
    fn clone(&self) -> Self {
        Self {
            app: self.app.clone(),
        }
    }
}

impl<R: Runtime> StepEnv for AppStepEnv<R> {
    type Busy = ActivityGuard<R>;

    fn with_state<T>(&self, f: impl FnOnce(&AppHandleState) -> T) -> T {
        let state: tauri::State<'_, AppHandleState> = self.app.state();
        f(&state)
    }

    fn changed(&self, slug: &str) {
        super::super::notify(&self.app, slug);
    }

    fn busy(&self, svc: &DoppelService, slug: &str, detail: &str, auto: bool) -> Self::Busy {
        svc.begin_activity(
            &self.app,
            slug,
            ActivityKind::Duty,
            None,
            Some(detail),
            auto,
        )
    }

    fn harness(
        &self,
        cfg: &DoppelConfig,
        default: Option<AgentKind>,
        tier: Tier,
    ) -> Option<AgentKind> {
        match tier {
            Tier::Cheap => resolve_observer_harness(cfg, default),
            Tier::Strong => resolve_strong_harness(cfg, default),
        }
    }

    fn auto_fix(&self, slug: &str, item_id: &str) {
        super::super::dispatch::spawn_auto_fix(&self.app, slug, item_id);
    }

    fn auto_research(&self, slug: &str, item_id: &str) {
        let svc = self.app.state::<DoppelService>().inner().clone();
        let (app, slug, item) = (self.app.clone(), slug.to_string(), item_id.to_string());
        tauri::async_runtime::spawn(async move {
            if let Err(skip) = svc.research(&app, &slug, Research::Item(item), false).await {
                debug!(?skip, project = %slug, "doppel: an update's investigation did not start");
            }
        });
    }

    fn material(
        &self,
        slug: &str,
        root: &Path,
        duty: &Duty,
    ) -> impl Future<Output = Result<Material, String>> + Send {
        let svc = self.app.state::<DoppelService>().inner().clone();
        let cfg = super::super::understanding::config_of(&self.app, slug);
        gather(svc, slug.to_string(), root.to_path_buf(), duty.clone(), cfg)
    }

    fn run(
        &self,
        svc: &DoppelService,
        run: StepRun,
        timeout: Duration,
    ) -> impl Future<Output = StepOut> + Send {
        let svc = svc.clone();
        async move {
            let started = Instant::now();
            let harness = run.harness;
            let (answer, usage) = match svc.exec_spec(harness, run.spec, run.scratch, timeout).await
            {
                Ok((stdout, last)) => match parse_answer(harness, &stdout, last.as_deref()) {
                    Ok((answer, usage)) => (Ok(answer), usage),
                    // Counted even when the answer was unusable.
                    Err(e) => (Err(e), RunUsage::parse(harness, &stdout)),
                },
                Err(e) => (Err(e), RunUsage::default()),
            };
            StepOut {
                answer,
                usage,
                ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            }
        }
    }
}

/// What each kind's step is shown, read by its own module.
async fn gather(
    svc: DoppelService,
    slug: String,
    root: PathBuf,
    duty: Duty,
    cfg: DoppelConfig,
) -> Result<Material, String> {
    match duty.kind {
        DutyKind::Operate => super::operate::material(&svc, &slug, &duty, &cfg),
        DutyKind::Respond => super::respond::material(&root, &duty).await,
        DutyKind::Maintain => super::maintain::material(&root, &duty).await,
        DutyKind::Tidy => tokio::task::spawn_blocking(move || super::tidy::material(&root, &duty))
            .await
            .map_err(|e| e.to_string()),
        DutyKind::Evolve => Ok(super::evolve::material(&svc, &slug, &root)),
        _ => Ok(Material::None),
    }
}

// ---- the gate ------------------------------------------------------------

/// What the picker read once per project for its look gate, which a duty
/// step's gate shares.
#[derive(Debug, Clone, Copy)]
pub(in super::super) struct ProjectBudget {
    pub budget: Budget,
    /// The harness's plan is nearly used.
    pub backing_off: bool,
    /// An agent session of the project is working.
    pub session_working: bool,
    /// A look runs in the project now.
    pub look_running: bool,
    /// Runs counted against its looks in the last 24 hours, and its share.
    pub look_runs_today: u32,
    pub look_share: u32,
}

/// What [`check_step`] decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum StepCheck {
    /// It may start.
    Go,
    /// Not now; nothing written.
    Skip,
    /// Not now, and the duty says until when, or that it waits for the
    /// developer: the project changed.
    Written,
}

/// Whether the model step of `duty_id` in `slug` may start on its own now
/// ([`work::step_gate`]). A deferral that says when to try again, or that
/// blocks the duty, is written onto it, and a block is told in the chat.
pub(in super::super) fn check_step(
    svc: &DoppelService,
    slug: &str,
    ledger: &Ledger,
    cfg: &DoppelConfig,
    duty_id: &str,
    project: &ProjectBudget,
    now: u64,
) -> StepCheck {
    let store = svc.store();
    let duties = store.duties(slug, DutyFilter::All);
    let Some(duty) = duties.iter().find(|d| d.id == duty_id && d.state.is_live()) else {
        return StepCheck::Skip;
    };
    let Some(spec) = work::spec(duty.kind) else {
        return StepCheck::Skip;
    };
    let kinds = kinds_by_id(&duties);
    let since = now.saturating_sub(DAY_MS);
    let kind_runs: Vec<u64> = ledger
        .runs
        .iter()
        .filter(|r| r.at_ms >= since && run_kind(r, &kinds) == Some(duty.kind))
        .map(|r| r.at_ms)
        .collect();
    let input = GateInput {
        duty,
        spec,
        budget: project.budget,
        estimate_micros: last_priced(ledger, &kinds, duty.kind),
        paused: ledger.paused || cfg.paused,
        muted: ledger.is_muted(spec.source) || cfg.is_muted(spec.source),
        backing_off: project.backing_off,
        session_working: project.session_working,
        kind_runs_today: u32::try_from(kind_runs.len()).unwrap_or(u32::MAX),
        oldest_kind_run_ms: kind_runs.iter().copied().min(),
        look_runs_today: project.look_runs_today,
        look_share: project.look_share,
        strong_runs_today: u32::try_from(runs_today(ledger, true) + svc.research_in_flight(slug))
            .unwrap_or(u32::MAX),
        strong_cap: cfg.daily_strong_cap,
        research_auto: cfg.research == Autonomy::Auto,
        step_in_flight: svc.duty_step_in_flight() || project.look_running,
        now_ms: now,
    };
    let Err(deferral) = work::step_gate(&input) else {
        return StepCheck::Go;
    };
    debug!(project = slug, duty = duty_id, why = %deferral.why, "doppel: duty step waits");
    let written = store.update_duty(slug, duty_id, now, |d| {
        work::apply_deferral(d, &deferral, now)
    });
    match written {
        Ok(Some(after)) if after != *duty => {
            if deferral.block {
                svc.post_tell(
                    slug,
                    &Tell {
                        duty_id: after.id.clone(),
                        item_id: after.item_id.clone(),
                        text: work::line(&after),
                        urgent: false,
                    },
                );
            }
            StepCheck::Written
        }
        Ok(_) => StepCheck::Skip,
        Err(e) => {
            warn!(error = %e, project = slug, "doppel: duty deferral not saved");
            StepCheck::Skip
        }
    }
}

/// Each duty's kind by its id, for the runs that name a duty.
fn kinds_by_id(duties: &[Duty]) -> BTreeMap<&str, DutyKind> {
    duties.iter().map(|d| (d.id.as_str(), d.kind)).collect()
}

/// The kind of duty a run was a step of, if it was one.
fn run_kind(run: &RunRecord, kinds: &BTreeMap<&str, DutyKind>) -> Option<DutyKind> {
    kinds.get(run.duty.as_deref()?).copied()
}

/// What the kind's last priced step cost, in millionths of a dollar.
fn last_priced(ledger: &Ledger, kinds: &BTreeMap<&str, DutyKind>, kind: DutyKind) -> Option<u64> {
    ledger
        .runs
        .iter()
        .rev()
        .filter(|r| run_kind(r, kinds) == Some(kind))
        .find_map(|r| r.cost_usd.or(r.estimated_cost_usd))
        .map(usd_micros)
}

fn usd_micros(usd: f64) -> u64 {
    (usd.max(0.0) * 1e6).round() as u64
}

// ---- the step ------------------------------------------------------------

/// Releases the app's one paid step however the step's task ends.
struct StepGuard {
    svc: DoppelService,
}

impl Drop for StepGuard {
    fn drop(&mut self) {
        self.svc.end_duty_step();
    }
}

/// A stronger step held as an investigation in flight, so the day's cap
/// of stronger runs counts it until it is recorded; released however the
/// step ends.
struct StrongSlot {
    svc: DoppelService,
    key: (String, String),
}

impl StrongSlot {
    /// `cap`: the day's cap a step doppel started keeps to; `None` for a
    /// click.
    fn take(
        svc: &DoppelService,
        slug: &str,
        duty_id: &str,
        cap: Option<usize>,
    ) -> Result<Self, String> {
        let key = (slug.to_string(), format!("duty:{duty_id}"));
        svc.reserve_research(&key, cap)
            .map_err(|skip| skip_text(skip).to_string())?;
        Ok(Self {
            svc: svc.clone(),
            key,
        })
    }
}

impl Drop for StrongSlot {
    fn drop(&mut self) {
        self.svc.release_research(&self.key);
    }
}

/// Take the app's one paid step for the duty `selection` names and run it
/// in the background. `None` when a step runs already, or `selection` is
/// not a duty's step.
pub(in super::super) fn start_step<E: StepEnv>(
    svc: &DoppelService,
    env: &E,
    slug: String,
    selection: Selection,
) -> Option<tauri::async_runtime::JoinHandle<()>> {
    let Action::DutyStep { duty_id } = &selection.action else {
        return None;
    };
    let duty_id = duty_id.clone();
    if !svc.begin_duty_step(&slug, &duty_id) {
        return None;
    }
    info!(project = %slug, duty = %duty_id, rung = ?selection.rung, "doppel: picked a duty step");
    let guard = StepGuard { svc: svc.clone() };
    let (svc, env) = (svc.clone(), env.clone());
    Some(tauri::async_runtime::spawn(async move {
        if let Err(why) = run_step(&svc, &env, &slug, &duty_id, Some(selection)).await {
            debug!(project = %slug, duty = %duty_id, %why, "doppel: duty step did not run");
        }
        drop(guard);
    }))
}

/// Run one model step of `duty_id`: its kind builds the job, the run
/// answers, code takes the answer onto the duty (or counts a failed try),
/// and the run is recorded with the duty's id. `selection`: what the
/// picker chose it for; `None` for a click, which the caps do not stop.
pub(in super::super) async fn run_step<E: StepEnv>(
    svc: &DoppelService,
    env: &E,
    slug: &str,
    duty_id: &str,
    selection: Option<Selection>,
) -> Result<(), String> {
    let started_at = now_ms();
    let duty = svc
        .store()
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .find(|d| d.id == duty_id)
        .ok_or(GONE)?;
    let spec = work::spec(duty.kind).ok_or("This version of raum cannot do that.")?;
    let tier = work::step_tier(&duty).unwrap_or(spec.tier);
    let (root, cfg, default) = env
        .with_state(|state| {
            let store = state.config_store.lock().ok()?;
            let project = store.read_project(slug).ok().flatten()?;
            let cfg = super::super::config_for_project(&store, slug);
            Some((project.root_path, cfg, project.agent_defaults.default))
        })
        .ok_or(GONE)?;
    let harness = env
        .harness(&cfg, default, tier)
        .ok_or("doppel has no harness to run this on.")?;
    let model = match tier {
        Tier::Cheap => cfg
            .model_for(harness)
            .cloned()
            .or_else(|| default_observer_model(harness)),
        Tier::Strong => cfg
            .strong
            .model_override()
            .or_else(|| harness_for(harness)?.default_model(ModelTier::Strong)),
    };
    // Read by code before anything is paid for; a read that fails is a
    // failed try, with no run.
    let mut material = match env.material(slug, &root, &duty).await {
        Ok(material) => material,
        Err(why) => {
            let now = now_ms();
            let _ = svc.store().update_duty(slug, duty_id, now, |d| {
                work::still_asking(d) && {
                    work::step_failed(d, &why, now);
                    true
                }
            });
            env.changed(slug);
            return Err(why);
        }
    };
    let job = work::job(
        &duty,
        &work::this_run(selection.as_ref()),
        &material,
        started_at,
    )
    .ok_or("This version of raum cannot do that.")?;
    let scratch = svc.run_dir(slug);
    let mode = if job.tool_less {
        HeadlessMode::Digest {
            schema: &job.schema,
        }
    } else {
        HeadlessMode::Triage {
            schema: &job.schema,
        }
    };
    let run_spec = headless_spec(
        harness,
        mode,
        model.as_ref(),
        DUTY_SYSTEM_PROMPT,
        &job.prompt,
        &root,
        &scratch,
    )
    .ok_or("doppel has no harness to run this on.")?;
    let model_id = run_spec.model.clone();
    let timeout = match tier {
        Tier::Cheap => STEP_TIMEOUT,
        Tier::Strong => STRONG_STEP_TIMEOUT,
    };
    // Not a failed try: the day's stronger runs are taken, or one runs.
    let _strong = match tier {
        Tier::Strong => {
            let cap = selection.is_some().then_some(cfg.daily_strong_cap as usize);
            Some(StrongSlot::take(svc, slug, duty_id, cap)?)
        }
        Tier::Cheap => None,
    };

    let out = {
        let _busy = env.busy(svc, slug, &duty.title, selection.is_some());
        env.run(
            svc,
            StepRun {
                harness,
                spec: run_spec,
                scratch,
            },
            timeout,
        )
        .await
    };

    let now = now_ms();
    // The files an answer names are counted by code before it is taken.
    if let Ok(answer) = &out.answer {
        for path in material.paths_to_confirm(answer) {
            let lines = file_lines(&root, &path);
            material.confirm(&path, lines);
        }
    }
    let estimated = out.usage.estimate(&model_id, &env.with_state(run_prices));
    let cost = out.usage.cost_usd.or(estimated).map_or(0, usd_micros);
    let mut tells: Vec<Tell> = Vec::new();
    let mut error: Option<String> = out.answer.as_ref().err().cloned();
    let mut moved_on = false;
    let written = svc.store().update_duty(slug, duty_id, now, |d| {
        work::count_run(d, cost);
        moved_on = !work::still_asking(d);
        if moved_on {
            return true;
        }
        match out
            .answer
            .as_ref()
            .map(|a| work::apply_answer(d, a, &material, now))
        {
            Ok(Ok(told)) => tells = told,
            Ok(Err(why)) => {
                work::step_failed(d, &why, now);
                error = Some(why);
            }
            Err(why) => work::step_failed(d, why, now),
        }
        true
    });
    if let Err(e) = &written {
        warn!(error = %e, project = slug, "doppel: duty step not saved");
    }
    let after = written.ok().flatten();
    let record = RunRecord {
        id: new_run_id(started_at),
        at_ms: started_at,
        kind: Some(ActivityKind::Duty),
        strong: tier == Tier::Strong,
        manual: selection.is_none(),
        harness: Some(harness),
        model: model_id,
        duration_ms: out.ms,
        cost_usd: out.usage.cost_usd,
        estimated_cost_usd: estimated,
        input_tokens: out.usage.input_tokens + out.usage.cached_tokens,
        output_tokens: out.usage.output_tokens,
        outcome: if error.is_some() {
            RunOutcome::Failed
        } else if moved_on {
            RunOutcome::Nothing
        } else {
            RunOutcome::Changed
        },
        error: error.clone(),
        selection: selection.clone(),
        duty: Some(duty_id.to_string()),
        ..RunRecord::default()
    };
    svc.mutate(slug, |ledger, now| {
        if let Some(picked) = &selection {
            ledger.situation.note_pick(picked, true, now);
        }
        ledger.record_run(record);
        true
    });
    for tell in &tells {
        svc.post_tell(slug, tell);
    }
    if let Some(after) = after.as_ref().filter(|d| d.kind == DutyKind::Tidy) {
        super::tidy::after_answer(svc, slug, after);
    }
    if let Some(after) = after.as_ref().filter(|d| d.kind == DutyKind::Operate) {
        super::operate::after_answer(svc, slug, after);
    }
    if let Some(after) = after
        .as_ref()
        .filter(|d| d.kind == DutyKind::Evolve && error.is_none() && !moved_on)
    {
        super::evolve::after_answer(svc, slug, after);
    }
    if let Some(after) = after.filter(|d| d.kind == DutyKind::Maintain && maintain::wants_fix(d)) {
        let backing_off = svc.backing_off(&cfg, Some(harness));
        super::maintain::after_fix_answer(svc, env, slug, &after, &material, &cfg, backing_off);
    }
    env.changed(slug);
    match error {
        Some(why) => {
            warn!(project = slug, duty = duty_id, %why, "doppel: duty step failed");
            Err(why)
        }
        None => Ok(()),
    }
}

// ---- clicks --------------------------------------------------------------

/// The duty a click on its own ⋯ entry `action` acts on (not `done` or
/// `drop`: those go through `doppel_duty_settle`), or why nothing happens.
pub(in super::super) fn check_act(
    store: &DoppelStore,
    slug: &str,
    duty_id: &str,
    action: &str,
) -> Result<Duty, String> {
    let duty = store
        .duties(slug, DutyFilter::All)
        .into_iter()
        .find(|d| d.id == duty_id)
        .ok_or(GONE)?;
    let own = !matches!(action, ACTION_DONE | ACTION_DROP);
    if !own || !duty.actions().contains(&action) {
        debug!(
            project = slug,
            duty = duty_id,
            action,
            "doppel: duty action refused"
        );
        return Err(duty.settle_refusal().to_string());
    }
    Ok(duty)
}

/// The developer picked one of a duty's own ⋯ entries. Returns the sentence
/// the hint line shows, or why nothing happened. A click is the developer
/// acting: it bypasses the duty's run and money caps, never a switch they
/// turned off.
pub(in super::super) async fn act<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    slug: &str,
    duty_id: &str,
    action: &str,
    arg: Option<&str>,
) -> Result<String, String> {
    let duty = check_act(svc.store(), slug, duty_id, action)?;
    match duty.kind {
        DutyKind::Respond => super::respond::act(app, svc, slug, &duty, action).await,
        DutyKind::Maintain => super::maintain::act(app, svc, slug, &duty, action).await,
        DutyKind::Tidy => super::tidy::act(app, svc, slug, &duty, action, arg).await,
        DutyKind::Operate => super::operate::act(app, svc, slug, &duty, action).await,
        DutyKind::Evolve => super::evolve::act(app, svc, slug, &duty, action),
        _ => Err(duty.settle_refusal().to_string()),
    }
}
