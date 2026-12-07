//! doppel — the per-project gap ledger kept by a cheap background observer.
//!
//! This module is the IPC surface; [`service`] owns triggers and observer
//! runs, and `raum_core::doppel` owns the model, the ledger rules, the prompt
//! and the per-harness headless command lines.
//!
//! The frontend reads one [`DoppelView`] per project (`doppel_get`) and
//! re-reads it on every `doppel-changed` event.

pub mod briefing;
mod convention;
pub mod dispatch;
mod duties;
mod learning;
mod pick;
pub mod picture;
mod process;
pub mod publish;
pub mod reach;
mod runtime;
pub mod service;
mod situation;
mod understanding;
mod user_line;
pub mod watch;

use raum_core::ConfigStore;
use raum_core::agent::AgentKind;
use raum_core::config::{
    Autonomy, DependabotMerge, DoppelConfig, OverlayReport, resolve_doppel_config,
};
use raum_core::doppel::effects::{Choice, EffectView};
use raum_core::doppel::harness::HARNESSES;
use raum_core::doppel::situation::{AnswerError, SituationQuestion};
use raum_core::doppel::sources::{SourceState, SourceView};
use raum_core::doppel::{Actor, Duty, DutyFilter, DutyState};
use raum_core::doppel::{Capability, Pace, PermissionOffer, Tempo, permission_offers};
use raum_core::doppel::{
    DismissReason, DoppelActivity, DoppelItem, ItemStatus, Knowledge, MessageScope, Origin,
    ProbeStatus, Rule, RunRecord, ThreadMessage, ThreadRole, default_observer_model,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

pub use service::{
    DOPPEL_CHANGED_EVENT, DoppelService, Outgoing, ReplyTarget, Research, RunSkip, SentMessage,
    ThreadPage, Trigger,
};

use crate::state::AppHandleState;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// Closed items stay visible in the "closed" fold this long.
const CLOSED_VISIBLE_MS: u64 = 2 * DAY_MS;
/// Thread messages sent to the webview.
const THREAD_VISIBLE: usize = 80;

/// The global and project behaviour shown in the inbox.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoppelSettings {
    pub research: Autonomy,
    pub fix: Autonomy,
    pub observe: Autonomy,
    pub auto_merge_dependabot: DependabotMerge,
    pub heartbeat_minutes: u32,
    pub ideas_days: u32,
}

#[derive(Debug, Deserialize)]
pub struct DoppelPreferencesPatch {
    research: Option<Autonomy>,
    fix: Option<Autonomy>,
    observe: Option<Autonomy>,
    auto_merge_dependabot: Option<DependabotMerge>,
    heartbeat_minutes: Option<u32>,
    daily_run_cap: Option<u32>,
    daily_strong_cap: Option<u32>,
    daily_scout_cap: Option<u32>,
    plan_ceiling_percent: Option<u32>,
    daily_budget_cents: Option<u32>,
    banners: Option<bool>,
    /// The harness doppel runs on: a harness's name, or `auto` for
    /// whichever the project uses.
    harness: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoppelView {
    pub project_slug: String,
    /// Global switch (`[doppel] enabled`).
    pub enabled: bool,
    /// Per-project pause.
    pub paused: bool,
    /// A look, a chat turn, a study or a reflection holds the project right
    /// now (they take turns). What exactly is in `activity`.
    pub running: bool,
    /// Everything doppel is doing for this project right now, oldest first:
    /// the heartbeat's polling, probes and merges, looks, studies,
    /// investigations, scouts and fixes being started. Empty when idle.
    pub activity: Vec<DoppelActivity>,
    /// How the project is being worked on — what doppel's effort follows.
    pub tempo: Tempo,
    /// Percent of the user's plan in use as last reported by a harness run,
    /// and whether doppel is holding back its routine work because of it.
    pub plan_used_percent: Option<u32>,
    pub backing_off: bool,
    /// The day's dollar budget in US cents (`0` = none), what doppel's runs
    /// and the sessions it started reported as cost in the last 24 h across
    /// every project, and whether that budget is spent.
    pub daily_budget_cents: u32,
    pub spent_today_usd: f64,
    pub budget_spent: bool,
    /// How freely doppel works with what is left of the budget.
    pub pace: Pace,
    /// What doppel asks to do on its own from now on, because the user kept
    /// doing it themselves.
    pub permission_offers: Vec<PermissionOffer>,
    /// What happened while the user was away, when they were away long
    /// enough for that to be worth a sentence.
    pub brief: Option<String>,
    /// Cheap online research scouts run in the last 24 h (this project) and
    /// the daily budget they share across projects.
    pub scouts_today: usize,
    pub daily_scout_cap: u32,
    /// Item ids a stronger agent is investigating (`""` = the ideas look).
    pub researching: Vec<String>,
    /// Harness triage runs on. `None` when no harness is installed.
    pub harness: Option<AgentKind>,
    /// Triage model id, empty for the harness's own default.
    pub model: String,
    /// Harness and model of the stronger agent (also what "Fix" launches).
    pub strong_harness: Option<AgentKind>,
    pub strong_model: String,
    /// Live items (open / claimed / landed), oldest first.
    pub items: Vec<DoppelItem>,
    /// Snoozed items, and items closed within the last two days, newest first.
    pub closed: Vec<DoppelItem>,
    pub rules: Vec<Rule>,
    /// Newest messages of the conversation, oldest first.
    pub thread: Vec<ThreadMessage>,
    /// What the messages in `thread` changed, asked or offer to undo, as
    /// the chat shows it (receipts, questions, Undo).
    pub effects: Vec<EffectView>,
    /// Open items the user has not seen — what lights the dot.
    pub unseen: usize,
    pub last_run: Option<RunRecord>,
    pub last_beat_ms: u64,
    pub runs_today: usize,
    pub strong_runs_today: usize,
    /// Sum of reported run costs in the last 24 h; `None` when the harness
    /// does not report cost.
    pub cost_today_usd: Option<f64>,
    pub daily_run_cap: u32,
    pub daily_strong_cap: u32,
    /// Tokens (prompt + output) doppel's own runs used in the last 24 h,
    /// cheap looks and stronger-agent investigations separately.
    pub tokens_today: u64,
    pub strong_tokens_today: u64,
    /// Tokens used in the last 24 h by sessions started from doppel (a card's
    /// ▶ or "Fix in a worktree", or doppel on its own). Read off their
    /// transcripts at the end of each turn.
    pub dispatched_tokens_today: u64,
    /// What doppel knows about the project and the probes it observes with.
    pub knowledge: Knowledge,
    /// When each watch last got an answer, and the watches that could not
    /// be read on the last heartbeat with the reason — so the inbox can
    /// say what "all clear" covers and what it could not see.
    pub checked_at_ms: std::collections::BTreeMap<String, u64>,
    pub blind: std::collections::BTreeMap<String, String>,
    /// What doppel has concluded about this developer from how its reports
    /// were taken. Shown, and forgettable one by one.
    pub lessons: Vec<raum_core::doppel::Lesson>,
    /// What it learned and wrote down here so far, counted by code (the
    /// line under the lessons in the project's settings).
    pub learning_counts: raum_core::doppel::learning::LearningCounts,
    pub settings: DoppelSettings,
    /// Every source of this project — built-in watches, custom watches and
    /// routines — with whether it runs and, if not, why. Health per source
    /// is in `checked_at_ms` / `blind`, keyed by the same id.
    pub sources: Vec<SourceView>,
    /// The doppel settings in force for this project and which file set
    /// them (`settings` above are the global defaults).
    pub project_config: ProjectDoppel,
    /// What doppel owes in this project now (live duties).
    pub duties: Vec<raum_core::doppel::DutyView>,
    /// The one open question doppel asks about where the project stands
    /// (shown in the chat with Yes and No).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub situation_question: Option<SituationQuestion>,
    /// The one open question which read-only checks doppel may run (shown
    /// in the chat with Allow and Not these).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_question: Option<raum_core::doppel::understanding::CheckQuestion>,
    /// The release steps doppel proposes to check later releases against
    /// (shown in the chat with Allow and Not this one).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipe_question: Option<RecipeQuestion>,
    /// A line the developer keeps telling their agents, proposed for the
    /// project's instruction file (shown in the chat with Allow and Not
    /// this one).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub convention_question: Option<ConventionQuestion>,
    /// Lines in the developer's own files its receipts can still undo.
    pub user_lines: Vec<UserLine>,
    /// A `DOPPEL.md` or `.raum.toml` instructions whose content nobody
    /// approved yet, one per path (plan 70 A6; shown in the chat with Allow
    /// and Not this one, and "Show the file" in the ⋯ menu).
    pub text_approvals: Vec<TextApproval>,
}

/// doppel's question whether it may follow a project text as it is now
/// (plan 70 A6).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextApproval {
    pub path: String,
    pub blob: String,
    /// Code-made, exact.
    pub text: String,
    /// The text, redacted, at most 6000 characters ("Show the file").
    pub preview: String,
    pub asked_ms: u64,
}

/// doppel's question under a line it proposes for the instruction file
/// (plan 70 §3.1).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConventionQuestion {
    pub id: String,
    /// Code-made, exact.
    pub text: String,
    pub asked_ms: u64,
    /// What the developer typed that it rests on ("Show what you typed").
    pub cited: Vec<learning::CitedView>,
}

/// A line doppel wrote into the developer's own instruction files that
/// Undo can still take out (plan 70 L9).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserLine {
    pub id: String,
    pub line: String,
}

/// doppel's question under release steps it saw (plan 25 §3.18).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipeQuestion {
    pub id: String,
    /// Code-made, exact.
    pub text: String,
    pub asked_ms: u64,
}

/// The settings in force for one project after its overlays.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDoppel {
    /// On globally and not switched off by `[doppel] enabled = false` here.
    pub enabled: bool,
    /// Paused by `[doppel] paused` in `project.toml` or `.raum.toml`.
    pub paused: bool,
    pub settings: DoppelSettings,
    /// `local`, `repo`, `overridden` (key + file) and `ignored` (what
    /// `.raum.toml` asked for and may not do).
    #[serde(flatten)]
    pub overlay: OverlayReport,
}

fn doppel_config(state: &AppHandleState) -> Result<DoppelConfig, String> {
    let store = state.config_store.lock().map_err(|e| e.to_string())?;
    store
        .read_config()
        .map(|cfg| cfg.doppel)
        .map_err(|e| e.to_string())
}

/// The doppel settings in force for `slug`.
pub(crate) fn config_for_project(store: &ConfigStore, slug: &str) -> DoppelConfig {
    resolve_for_project(store, slug).0
}

/// Global `[doppel]`, then the project's own `[doppel]` in `project.toml`,
/// then the committed one in `.raum.toml` (which may only make doppel do
/// less) — and what each overlay decided.
pub(crate) fn resolve_for_project(
    store: &ConfigStore,
    slug: &str,
) -> (DoppelConfig, OverlayReport) {
    let global = store.read_config().map(|c| c.doppel).unwrap_or_default();
    let project = store.read_project(slug).ok().flatten();
    let repo = project
        .as_ref()
        .and_then(|p| store.read_raum_toml(&p.root_path).ok().flatten())
        .and_then(|r| r.doppel);
    let local = project.and_then(|p| p.doppel);
    resolve_doppel_config(&global, local.as_ref(), repo.as_ref())
}

fn project_doppel_config(state: &AppHandleState, slug: &str) -> (DoppelConfig, OverlayReport) {
    state
        .config_store
        .lock()
        .ok()
        .map(|store| resolve_for_project(&store, slug))
        .unwrap_or_default()
}

fn settings_of(cfg: &DoppelConfig) -> DoppelSettings {
    DoppelSettings {
        research: cfg.research,
        fix: cfg.fix,
        observe: cfg.observe,
        auto_merge_dependabot: cfg.auto_merge_dependabot,
        heartbeat_minutes: cfg.heartbeat_minutes,
        ideas_days: cfg.ideas_days,
    }
}

fn project_default(state: &AppHandleState, slug: &str) -> Option<AgentKind> {
    state
        .config_store
        .lock()
        .ok()
        .and_then(|s| s.effective_project(slug).ok().flatten())
        .and_then(|p| p.agent_defaults.default)
}

fn update_config(state: &AppHandleState, f: impl FnOnce(&mut DoppelConfig)) -> Result<(), String> {
    let store = state.config_store.lock().map_err(|e| e.to_string())?;
    let mut cfg = store.read_config().map_err(|e| e.to_string())?;
    f(&mut cfg.doppel);
    store.write_config(&cfg).map_err(|e| e.to_string())
}

fn build_view(state: &AppHandleState, svc: &DoppelService, slug: &str) -> DoppelView {
    let global = doppel_config(state).unwrap_or_default();
    let (cfg, overlay) = project_doppel_config(state, slug);
    let default = project_default(state, slug);
    let harness = service::resolve_observer_harness(&cfg, default);
    let model = harness
        .and_then(|k| {
            cfg.model_for(k)
                .cloned()
                .or_else(|| default_observer_model(k))
        })
        .map(|m| m.model)
        .unwrap_or_default();

    let ledger = svc.ledger(slug);
    let thread = svc.thread(slug, THREAD_VISIBLE);
    let now = service::now_ms();
    let live_duties = svc.store().duties(slug, DutyFilter::Live);
    let day_ago = now.saturating_sub(DAY_MS);
    let spent_micros = svc.spent_today_micros(state, now);
    let (mut items, mut closed): (Vec<DoppelItem>, Vec<DoppelItem>) = ledger
        .items
        .iter()
        .filter(|i| i.status.is_live() || now.saturating_sub(i.updated_at_ms) <= CLOSED_VISIBLE_MS)
        .cloned()
        .partition(|i| i.status.is_live() && i.status != ItemStatus::Snoozed);
    items.sort_by_key(|i| i.created_at_ms);
    closed.sort_by_key(|i| std::cmp::Reverse(i.updated_at_ms));

    let todays: Vec<&RunRecord> = ledger.runs.iter().filter(|r| r.at_ms >= day_ago).collect();
    // doppel's own runs plus the sessions it started.
    let costs: Vec<f64> = todays
        .iter()
        .filter_map(|r| r.cost_usd)
        .chain(
            ledger
                .items
                .iter()
                .filter(|i| i.dispatched && i.dispatch_at_ms >= day_ago)
                .filter(|i| i.dispatch_cost_micros > 0)
                .map(|i| i.dispatch_cost_micros as f64 / 1e6),
        )
        .collect();
    let sources = raum_core::doppel::sources::source_views(
        &cfg,
        &SourceState::load(&svc.sources_path(slug)),
        |watch| ledger.is_muted(watch),
        watch::local_utc_offset(),
    );
    DoppelView {
        project_slug: slug.to_string(),
        enabled: global.enabled,
        paused: ledger.paused,
        running: svc.is_running(slug),
        activity: svc.activity(slug),
        tempo: ledger.tempo(now),
        plan_used_percent: svc
            .plan_use(harness)
            .map(|used| (used * 100.0).round() as u32),
        backing_off: svc.backing_off(&cfg, harness),
        daily_budget_cents: cfg.daily_budget_cents,
        spent_today_usd: spent_micros as f64 / 1e6,
        budget_spent: cfg.daily_budget_cents > 0
            && spent_micros >= u64::from(cfg.daily_budget_cents) * 10_000,
        pace: svc.pace(state, &cfg, harness),
        permission_offers: if global.enabled && !ledger.paused {
            permission_offers(&ledger, &cfg)
        } else {
            Vec::new()
        },
        brief: return_brief(
            &ledger,
            &brief_duties(svc, slug, ledger.seen_at_ms, &live_duties),
            now,
        ),
        scouts_today: todays.iter().filter(|r| r.scout).count(),
        daily_scout_cap: cfg.daily_scout_cap,
        researching: svc.researching(slug),
        harness,
        model,
        strong_harness: service::resolve_strong_harness(&cfg, default),
        strong_model: cfg.strong.model.clone().unwrap_or_default(),
        unseen: unseen(&ledger, &thread),
        items,
        closed,
        rules: ledger.rules.clone(),
        effects: svc.effects_shown(&state.config_store, slug, &ledger, &thread),
        thread,
        last_run: ledger.runs.last().cloned(),
        last_beat_ms: ledger.last_beat_ms,
        runs_today: todays
            .iter()
            .filter(|r| !r.strong && !r.scout && !r.study && !r.manual)
            .count(),
        strong_runs_today: todays.iter().filter(|r| r.strong).count(),
        cost_today_usd: (!costs.is_empty()).then(|| costs.iter().sum()),
        // This project's share of the shared budget, by what it has going.
        daily_run_cap: raum_core::doppel::budget_share(
            cfg.daily_run_cap,
            ledger.budget_weight(now),
            &svc.weights(state, now),
            3,
        ),
        daily_strong_cap: cfg.daily_strong_cap,
        dispatched_tokens_today: ledger
            .items
            .iter()
            .filter(|i| i.dispatched && i.dispatch_at_ms >= day_ago)
            .map(|i| i.dispatch_input_tokens + i.dispatch_output_tokens)
            .sum(),
        knowledge: ledger.knowledge.clone(),
        lessons: ledger.lessons.clone(),
        learning_counts: learning::learning_counts(svc, slug, &ledger),
        checked_at_ms: ledger.checked_at_ms.clone(),
        blind: ledger.blind.clone(),
        tokens_today: tokens(&todays, false),
        strong_tokens_today: tokens(&todays, true),
        settings: settings_of(&global),
        sources,
        project_config: ProjectDoppel {
            enabled: cfg.enabled,
            paused: cfg.paused,
            settings: settings_of(&cfg),
            overlay,
        },
        duties: picture::duty_views(&live_duties),
        situation_question: ledger.situation.question.clone(),
        check_question: ledger.understanding.question.clone(),
        recipe_question: ledger
            .understanding
            .proposed_recipe()
            .map(|r| RecipeQuestion {
                id: r.id.clone(),
                text: r.question(),
                asked_ms: r.at_ms,
            }),
        convention_question: raum_core::doppel::learning::proposed_convention(&ledger).map(|c| {
            ConventionQuestion {
                id: c.id.clone(),
                text: raum_core::doppel::learning::convention_question(
                    c,
                    now,
                    watch::local_utc_offset() / 60,
                ),
                asked_ms: c.created_at_ms,
                cited: learning::cited_views(svc.store(), slug, &c.evidence),
            }
        }),
        user_lines: raum_core::doppel::learning::developer::undoable(&ledger)
            .into_iter()
            .map(|c| UserLine {
                id: c.id.clone(),
                line: c.line.clone(),
            })
            .collect(),
        text_approvals: if global.enabled && cfg.enabled {
            let name = service::project_name(&state.config_store, slug);
            ledger
                .text_questions
                .iter()
                .map(|q| TextApproval {
                    path: q.path.clone(),
                    blob: q.blob.clone(),
                    text: raum_core::doppel::approval::question_text(q, &name),
                    preview: q.preview.clone(),
                    asked_ms: q.asked_ms,
                })
                .collect()
        } else {
            Vec::new()
        },
    }
}

/// The duties a return brief counts: the live ones and those that changed
/// since the user last opened the inbox.
fn brief_duties(svc: &DoppelService, slug: &str, since: u64, live: &[Duty]) -> Vec<Duty> {
    let mut duties = live.to_vec();
    if since > 0 {
        duties.extend(
            svc.store()
                .duties(slug, DutyFilter::TouchedSince(since))
                .into_iter()
                .filter(|d| !d.state.is_live()),
        );
    }
    duties
}

/// Everything that arrived since the inbox was last opened and that the
/// user would want to know about: new cards, doppel's replies and reports,
/// and the check question (once, however many checks it asks about).
fn unseen(ledger: &raum_core::doppel::Ledger, thread: &[ThreadMessage]) -> usize {
    let since = ledger.seen_at_ms;
    let said = thread
        .iter()
        .filter(|m| m.role == ThreadRole::Doppel && m.at_ms > since)
        .count();
    let asked = ledger
        .understanding
        .question
        .as_ref()
        .is_some_and(|q| q.asked_ms > since);
    let proposed = raum_core::doppel::learning::proposed_convention(ledger)
        .is_some_and(|c| c.created_at_ms > since);
    let texts = ledger
        .text_questions
        .iter()
        .filter(|q| q.asked_ms > since)
        .count();
    ledger.unseen_count() + said + usize::from(asked) + usize::from(proposed) + texts
}

/// Away for at least this long before a return brief is worth showing.
const BRIEF_AFTER_MS: u64 = 6 * 60 * 60 * 1000;

/// One sentence on what happened since the user last opened the inbox.
/// Deterministic — counted from the ledger and the project's duties, no
/// model involved.
fn return_brief(ledger: &raum_core::doppel::Ledger, duties: &[Duty], now: u64) -> Option<String> {
    let since = ledger.seen_at_ms;
    if since == 0 || now.saturating_sub(since) < BRIEF_AFTER_MS {
        return None;
    }
    let count = |f: &dyn Fn(&DoppelItem) -> bool| ledger.items.iter().filter(|i| f(i)).count();
    let new = count(&|i| i.status == ItemStatus::Open && i.created_at_ms > since);
    let on_it = count(&|i| i.status == ItemStatus::Claimed && i.updated_at_ms > since);
    let done = count(&|i| i.status == ItemStatus::Done && i.updated_at_ms > since);
    let scouted = ledger
        .scouted
        .values()
        .filter(|s| s.last_ms > since)
        .count();
    let probes_changed = ledger
        .knowledge
        .probes
        .iter()
        .filter(|p| p.last_run_ms > since && p.last_exit.is_some_and(|c| c != 0))
        .count();
    let settled = duties
        .iter()
        .filter(|d| d.state == DutyState::Done && d.closed_at_ms.is_some_and(|c| c > since))
        .count();
    let needs_you = duties
        .iter()
        .filter(|d| d.state.is_live() && !d.kind.standing())
        .filter(|d| d.next_actor == Actor::Developer && d.actor_since_ms > since)
        .count();
    // Seen failing while away; a failing health check is already counted
    // with the probes.
    let failing = duties
        .iter()
        .filter(|d| d.state.is_live() && d.kind.standing() && d.observed_at_ms > since)
        .filter(|d| !d.subject.starts_with("operations:"))
        .count();
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut parts = Vec::new();
    if new > 0 {
        parts.push(plural(new, "new thing for you", "new things for you"));
    }
    if done > 0 {
        parts.push(plural(done, "item got handled", "items got handled"));
    }
    if on_it > 0 {
        parts.push(plural(on_it, "is being worked on", "are being worked on"));
    }
    if settled > 0 {
        parts.push(plural(
            settled,
            "thing doppel followed is settled",
            "things doppel followed are settled",
        ));
    }
    if needs_you > 0 {
        parts.push(plural(needs_you, "needs you", "need you"));
    }
    if failing > 0 {
        parts.push(plural(
            failing,
            "failure is still reported",
            "failures are still reported",
        ));
    }
    if probes_changed > 0 {
        parts.push(plural(
            probes_changed,
            "probe is failing",
            "probes are failing",
        ));
    }
    if scouted > 0 {
        parts.push(format!(
            "I researched {}",
            plural(scouted, "dependency", "dependencies")
        ));
    }
    if parts.is_empty() {
        return None;
    }
    let hours = now.saturating_sub(since) / (60 * 60 * 1000);
    let away = if hours >= 48 {
        format!("{} days", hours / 24)
    } else {
        format!("{hours} hours")
    };
    Some(format!(
        "Since you were last here ({away} ago): {}.",
        parts.join(", ")
    ))
}

fn tokens(runs: &[&RunRecord], strong: bool) -> u64 {
    runs.iter()
        .filter(|r| r.strong == strong)
        .map(|r| r.input_tokens + r.output_tokens)
        .sum()
}

/// `doppel/<title-slug>-<id>` — the branch a fix is made on.
fn fix_branch(item: &DoppelItem) -> String {
    let mut slug = String::new();
    for c in item.title.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        format!("doppel/{}", item.id)
    } else {
        format!("doppel/{slug}-{}", item.id)
    }
}

fn notify<R: Runtime>(app: &AppHandle<R>, slug: &str) {
    // A decision whose card was just acted on stops waiting before the
    // frontend reads the change.
    duties::decision::settle_now(app, slug);
    let _ = app.emit(
        DOPPEL_CHANGED_EVENT,
        serde_json::json!({ "projectSlug": slug }),
    );
}

#[tauri::command(async)]
pub fn doppel_get(
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    project_slug: String,
) -> DoppelView {
    build_view(&state, &svc, &project_slug)
}

#[tauri::command(async)]
pub fn doppel_get_preferences(state: State<'_, AppHandleState>) -> Result<DoppelConfig, String> {
    doppel_config(&state)
}

/// Flip the global switch. Turning it on starts getting to know every
/// visible project that is not hydrated yet — queued, one project at a time
/// — but no look: the next finished turn (or "look now") brings that.
#[tauri::command(async)]
pub fn doppel_set_enabled<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppHandleState>,
    enabled: bool,
) -> Result<(), String> {
    {
        let store = state.config_store.lock().map_err(|e| e.to_string())?;
        let mut cfg = store.read_config().map_err(|e| e.to_string())?;
        cfg.doppel.enabled = enabled;
        store.write_config(&cfg).map_err(|e| e.to_string())?;
    }
    if let Some(svc) = app.try_state::<DoppelService>().filter(|_| enabled) {
        for slug in svc.hydration_candidates(&app) {
            svc.hydrate_soon(&app, &slug);
        }
    }
    // Every open project view shows the switch; an empty slug means "all".
    notify(&app, "");
    Ok(())
}

#[tauri::command(async)]
pub fn doppel_set_paused<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    paused: bool,
) {
    svc.mutate(&project_slug, |ledger, _| {
        let changed = ledger.paused != paused;
        ledger.paused = paused;
        changed
    });
    notify(&app, &project_slug);
}

#[tauri::command(async)]
pub fn doppel_item_dismiss<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
    reason: DismissReason,
) {
    dismiss_item(&svc, &project_slug, &id, reason);
    notify(&app, &project_slug);
}

/// Close card `id` for `reason`. The click is kept for learning.
fn dismiss_item(svc: &DoppelService, slug: &str, id: &str, reason: DismissReason) -> bool {
    let verdict = match reason {
        DismissReason::NotWanted => "dismiss",
        DismissReason::AlreadyDone => "already_done",
        DismissReason::Wrong => "dismiss_wrong",
    };
    learning::clicked_card(svc, slug, id, verdict, |ledger, now| {
        ledger.dismiss(id, reason, now)
    })
}

#[tauri::command(async)]
pub fn doppel_item_snooze<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
    hours: u32,
) {
    snooze_item(&svc, &project_slug, &id, hours);
    notify(&app, &project_slug);
}

/// Put card `id` away for `hours`. The click is kept for learning.
fn snooze_item(svc: &DoppelService, slug: &str, id: &str, hours: u32) -> bool {
    learning::clicked_card(svc, slug, id, "snooze", |ledger, now| {
        ledger.snooze(
            id,
            now + u64::from(hours.clamp(1, 24 * 30)) * 60 * 60 * 1000,
            now,
        )
    })
}

/// Put a closed or snoozed item back on the doppel.
#[tauri::command(async)]
pub fn doppel_item_restore<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
) {
    learning::clicked_card(&svc, &project_slug, &id, "restore", |ledger, now| {
        ledger.restore(&id, now)
    });
    notify(&app, &project_slug);
}

/// The user started a harness on this item. Marks it claimed immediately;
/// the `doppel:<id>` marker in the launch prompt then binds the exact session
/// once the harness reports its first prompt.
#[tauri::command(async)]
pub fn doppel_item_started<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
    harness: Option<AgentKind>,
    session_id: Option<String>,
) {
    start_item(&svc, &project_slug, &id, harness, session_id);
    notify(&app, &project_slug);
}

/// Mark card `id` claimed by the session the developer started on it. The
/// click is kept for learning.
fn start_item(
    svc: &DoppelService,
    slug: &str,
    id: &str,
    harness: Option<AgentKind>,
    session_id: Option<String>,
) -> bool {
    learning::clicked_card(svc, slug, id, "started", |ledger, now| {
        let Some(item) = ledger.item_mut(id) else {
            return false;
        };
        if !item.status.is_live() {
            return false;
        }
        item.status = ItemStatus::Claimed;
        item.dispatched = true;
        item.dispatched_at_ms = now;
        // A session raum started itself is known at once; one started
        // through a pane is bound later by the marker in its first prompt.
        if session_id.is_some() {
            item.claimed_by.clone_from(&session_id);
        }
        item.claimed_harness = harness;
        item.snoozed_until_ms = None;
        item.updated_at_ms = now;
        true
    })
}

/// "Look now": poll the watches, then let triage look. Resolves once the
/// look has finished; `Err` carries why it did not start.
#[tauri::command]
pub async fn doppel_run_now<R: Runtime>(
    app: AppHandle<R>,
    project_slug: String,
    first_look: Option<bool>,
) -> Result<(), RunSkip> {
    let svc = app.state::<DoppelService>().inner().clone();
    let (cfg, root) = {
        let state = app.state::<AppHandleState>();
        let (cfg, _) = project_doppel_config(&state, &project_slug);
        let root = state
            .config_store
            .lock()
            .ok()
            .and_then(|s| s.read_project(&project_slug).ok().flatten())
            .map(|p| p.root_path);
        (cfg, root.ok_or(RunSkip::UnknownProject)?)
    };
    if !cfg.enabled {
        return Err(RunSkip::Disabled);
    }
    let trigger = if first_look == Some(true) {
        Trigger::FirstLook
    } else {
        Trigger::Manual
    };
    match svc
        .beat_now(&app, &project_slug, &root, &cfg, trigger)
        .await
    {
        Err(RunSkip::AlreadyRunning) => Ok(()),
        other => other,
    }
}

/// The user wrote to doppel. Resolves once the message is stored, with its
/// seq; what it changed and the answer arrive as `doppel-changed` events.
/// `scope`: this project (the default) or every project. `reply_to`: what
/// they replied to, a message's seq (as older callers send it) or
/// `{ seq, itemId }` for a card's bubble. An empty message is not sent.
#[tauri::command(async)]
pub fn doppel_send<R: Runtime>(
    app: AppHandle<R>,
    project_slug: String,
    text: String,
    scope: Option<MessageScope>,
    reply_to: Option<ReplyTarget>,
) -> Result<Option<SentMessage>, RunSkip> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let svc = app.state::<DoppelService>().inner().clone();
    let outgoing = Outgoing {
        scope: scope.unwrap_or_default(),
        text,
        reply_to,
    };
    svc.send(&app, &project_slug, &outgoing)
        .map(|seq| Some(SentMessage { seq }))
}

/// The developer answered one of doppel's questions in the chat with one of
/// its buttons. Only ever called from a click. Returns the effect as it is
/// now; anything no longer waiting for an answer is refused.
#[tauri::command]
pub async fn doppel_effect_confirm<R: Runtime>(
    app: AppHandle<R>,
    project_slug: String,
    effect_id: u64,
    choice: Choice,
) -> Result<EffectView, String> {
    let svc = app.state::<DoppelService>().inner().clone();
    svc.effect_confirm(&app, &project_slug, effect_id, choice)
        .await
}

/// Undo in a message's ⋯ menu: what the effect changed is put back while
/// it is still as the effect left it.
#[tauri::command(async)]
pub fn doppel_effect_undo<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    effect_id: u64,
) -> Result<EffectView, String> {
    svc.effect_undo(&app, &project_slug, effect_id)
}

/// Older messages of the chat, before `before_seq`, with their effects.
#[tauri::command(async)]
pub fn doppel_thread_page<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    before_seq: u64,
    limit: usize,
) -> ThreadPage {
    svc.thread_page(&app, &project_slug, before_seq, limit)
}

/// Send again: a message doppel could not read is read once more. Any other
/// message is refused.
#[tauri::command(async)]
pub fn doppel_message_retry<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    seq: u64,
) -> Result<(), String> {
    svc.send_again(&app, &project_slug, seq)
}

/// The user had the inbox open. `item_ids` are the cards that were on
/// screen; only those count as seen. Without it (an older caller) every
/// open card does.
#[tauri::command(async)]
pub fn doppel_mark_seen<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    item_ids: Option<Vec<String>>,
) {
    svc.mutate(&project_slug, |ledger, now| {
        // Replies and requests count as unseen too, so "nothing unseen" is
        // not knowable from the ledger alone; a second of slack keeps a
        // re-render from rewriting the file in a loop.
        let stale = now.saturating_sub(ledger.seen_at_ms) > 1000;
        // Cards that scrolled into view since the last call still count,
        // even inside that second.
        let newly_shown = item_ids.as_ref().is_some_and(|ids| {
            let day = now / (24 * 60 * 60 * 1000);
            ledger
                .items
                .iter()
                .any(|i| ids.contains(&i.id) && i.last_seen_day != day)
        });
        if stale || newly_shown {
            ledger.mark_seen(now, item_ids.as_deref());
        }
        stale || newly_shown
    });
    notify(&app, &project_slug);
}

/// Dispatch the stronger agent on an item, read-only. Returns as soon as it
/// has started; the report arrives in the thread.
#[tauri::command]
pub async fn doppel_research<R: Runtime>(
    app: AppHandle<R>,
    project_slug: String,
    id: String,
) -> Result<(), RunSkip> {
    let svc = app.state::<DoppelService>().inner().clone();
    if svc.researching(&project_slug).contains(&id) {
        return Err(RunSkip::AlreadyRunning);
    }
    ask_research(&svc, &project_slug, &id);
    svc.post(
        &project_slug,
        ThreadRole::Event,
        "Asked a stronger agent to look into this.",
        Some(&id),
    );
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let what = Research::Item(id.clone());
        if let Err(skip) = svc.research(&handle, &project_slug, what, true).await {
            tracing::debug!(?skip, "doppel: manual research did not start");
            // The thread already says it was asked for; say that it did not
            // happen instead of leaving the card waiting for a report.
            if skip != RunSkip::AlreadyRunning {
                svc.post(
                    &project_slug,
                    ThreadRole::Event,
                    &format!(
                        "The investigation did not start ({}).",
                        service::skip_text(skip)
                    ),
                    Some(&id),
                );
                notify(&handle, &project_slug);
            }
        }
    });
    Ok(())
}

/// The developer asked for an investigation of card `id`: a sign of
/// interest in it, unlike one doppel starts on its own. The click is kept
/// for learning, each time it is asked.
fn ask_research(svc: &DoppelService, slug: &str, id: &str) {
    let mut episode = None;
    svc.mutate(slug, |ledger, now| {
        let Some(item) = ledger.item_mut(id) else {
            return false;
        };
        let first = !std::mem::replace(&mut item.research_requested, true);
        episode = Some(raum_core::doppel::learning::click_on_card(
            ledger, id, "research", now,
        ));
        first
    });
    learning::record(svc, slug, episode);
}

/// Stop one check, or allow again one the owner said no to (the project's
/// settings). A check doppel proposes is allowed only through the chat's
/// question (`doppel_checks_answer`).
#[tauri::command(async)]
pub fn doppel_probe_set<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
    status: ProbeStatus,
) -> Result<(), String> {
    let set = understanding::set_probe(&svc, &project_slug, &id, status);
    notify(&app, &project_slug);
    set
}

/// What the owner does to a log target in the project's settings. Allowing
/// one is not here: only the check question's click allows a target
/// (`answer_checks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogTargetChange {
    /// Stop reading it; kept as "you said no", so it is not proposed again.
    Denied,
    /// Forget it, and the probe it stood for.
    Removed,
}

/// The owner stopped or removed a log target in the project's own
/// settings (`Knowledge::deny_target`, `Knowledge::remove_target`). No model
/// op reaches either.
#[tauri::command(async)]
pub fn doppel_log_target_set<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
    change: LogTargetChange,
) -> Result<(), String> {
    let set = set_log_target(&svc, &project_slug, &id, change);
    notify(&app, &project_slug);
    set
}

/// [`doppel_log_target_set`] without the app.
fn set_log_target(
    svc: &DoppelService,
    slug: &str,
    id: &str,
    change: LogTargetChange,
) -> Result<(), String> {
    let mut found = false;
    svc.mutate(slug, |ledger, _| {
        found = match change {
            LogTargetChange::Denied => ledger.knowledge.deny_target(id),
            LogTargetChange::Removed => ledger.knowledge.remove_target(id),
        };
        found
    });
    if found {
        Ok(())
    } else {
        Err("doppel no longer has that.".to_string())
    }
}

/// Answer doppel's question whether it may do something on its own in this
/// project from now on. `auto` is written to the project's own
/// `project.toml`; `keep_asking` only stops the question from coming back.
/// Only ever called from a click. Taking it back is said in the chat (the
/// `ask` op, `service::ask_changes`).
#[tauri::command(async)]
pub fn doppel_permission_set<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    capability: Capability,
    answer: PermissionAnswer,
) -> Result<(), String> {
    let key = capability.key();
    if let Some(to) = match answer {
        PermissionAnswer::Auto => Some(Autonomy::Auto),
        PermissionAnswer::KeepAsking => None,
    } {
        service::set_project_autonomy(&state, &project_slug, capability, to)?;
    }
    learning::clicked(
        &svc,
        &project_slug,
        key,
        capability_text(capability),
        match answer {
            PermissionAnswer::Auto => "allow",
            PermissionAnswer::KeepAsking => "deny",
        },
    );
    svc.mutate(&project_slug, |ledger, _| {
        let declined = ledger.keep_asking.iter().any(|k| k == key);
        match answer {
            PermissionAnswer::KeepAsking if !declined => ledger.keep_asking.push(key.to_string()),
            PermissionAnswer::Auto if declined => ledger.keep_asking.retain(|k| k != key),
            _ => return false,
        }
        true
    });
    if answer == PermissionAnswer::Auto {
        let what = capability_text(capability);
        svc.post(
            &project_slug,
            ThreadRole::Event,
            &format!(
                "From now on I {what} on my own in this project. Settings → doppel takes it back."
            ),
            None,
        );
    }
    notify(&app, &project_slug);
    Ok(())
}

/// What doppel may do on its own, in the words of its question.
fn capability_text(capability: Capability) -> &'static str {
    match capability {
        Capability::Research => "start investigations",
        Capability::Fix => "start fixes in a new worktree",
        Capability::Observe => "run the read-only health checks I propose",
    }
}

/// The user's answer to a permission question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionAnswer {
    /// Do it without asking from now on.
    Auto,
    /// Not now, and do not offer it again.
    KeepAsking,
}

/// What is said when an answer or a "Not right" could not be saved.
const SITUATION_NOT_SAVED: &str = "doppel could not save that. Try again.";

/// The developer clicked Yes or No under doppel's question about where the
/// project stands. Only ever called from a click: the answer is theirs. The
/// receipt goes into the chat once the change is saved.
#[tauri::command(async)]
pub fn doppel_situation_answer<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    question_id: String,
    yes: bool,
) -> Result<(), String> {
    let answered = answer_situation(&svc, &project_slug, &question_id, yes);
    notify(&app, &project_slug);
    answered
}

/// [`doppel_situation_answer`] without the app. A question about something
/// that is gone is closed all the same.
fn answer_situation(
    svc: &DoppelService,
    slug: &str,
    question_id: &str,
    yes: bool,
) -> Result<(), String> {
    let offset_min = watch::local_utc_offset() / 60;
    let mut answered = Err(AnswerError::NotOpen);
    svc.mutate(slug, |ledger, now| {
        answered = ledger.situation.answer(question_id, yes, now, offset_min);
        answered != Err(AnswerError::NotOpen)
    });
    let change = answered.map_err(|e| e.message().to_string())?;
    // Still open after the save: it was not kept, so no receipt.
    if svc
        .ledger(slug)
        .situation
        .question
        .is_some_and(|q| q.id == question_id)
    {
        return Err(SITUATION_NOT_SAVED.to_string());
    }
    svc.post(slug, ThreadRole::Event, &change.line, None);
    Ok(())
}

/// The owner's click on the check question: `allow` runs every check not
/// left out (each checked again first), otherwise none of them. Only ever
/// called from a click; no model output reaches it.
#[tauri::command(async)]
pub fn doppel_checks_answer<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    question_id: String,
    allow: bool,
) -> Result<(), String> {
    let answered = understanding::answer(&svc, &project_slug, &question_id, allow);
    notify(&app, &project_slug);
    answered
}

/// The owner's click under the release steps doppel proposed: `allow`
/// checks later releases against them, otherwise they are declined. Only
/// ever called from a click; no model output reaches it.
#[tauri::command(async)]
pub fn doppel_recipe_answer<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    recipe_id: String,
    allow: bool,
) -> Result<(), String> {
    let answered = understanding::answer_recipe(&svc, &project_slug, &recipe_id, allow);
    notify(&app, &project_slug);
    answered
}

/// The developer's Allow or Not this one under a line doppel proposes for
/// the project's instruction file. Only ever called from a click; no model
/// output reaches it. Returns the sentence the chat shows.
#[tauri::command(async)]
pub fn doppel_convention_answer<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    convention_id: String,
    allow: bool,
) -> Result<String, String> {
    let answered = learning::answer_convention(&svc, &project_slug, &convention_id, allow);
    notify(&app, &project_slug);
    let (said, convention) = answered?;
    // A line for the developer's own files (plan 70 L9): written now, into
    // raum's block of each file, with a receipt whose Undo takes it out.
    if allow && convention.developer.is_some() {
        let home = user_line::home().ok_or_else(|| "Your home folder is not known.".to_string())?;
        let said = user_line::write(&svc, &project_slug, &convention.id, &home);
        notify(&app, &project_slug);
        return Ok(said);
    }
    // Allow: the line's own worktree, its commit and the publisher, in the
    // background.
    if allow {
        let svc = svc.inner().clone();
        tauri::async_runtime::spawn(async move {
            convention::apply(&app, &svc, &project_slug, &convention.id).await;
        });
    }
    Ok(said)
}

/// The developer's Undo on a line doppel wrote into their own instruction
/// files (plan 70 L9), from the receipt's ⋯ menu. Only ever called from a
/// click. Returns the sentence the chat shows.
#[tauri::command(async)]
pub fn doppel_user_line_undo<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    convention_id: String,
) -> Result<String, String> {
    let home = user_line::home().ok_or_else(|| "Your home folder is not known.".to_string())?;
    let undone = user_line::undo(&svc, &project_slug, &convention_id, &home);
    notify(&app, &project_slug);
    undone
}

/// The developer's Allow or Not this one under doppel's question whether
/// it may follow a `DOPPEL.md` or `.raum.toml` instructions as they are now
/// (plan 70 A6). Only ever called from a click; no model output reaches it.
/// Refused when the content changed since it was asked about. Returns the
/// sentence the chat shows.
#[tauri::command(async)]
pub fn doppel_text_approve<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    path: String,
    blob: String,
    allow: bool,
) -> Result<String, String> {
    let root = state
        .config_store
        .lock()
        .ok()
        .and_then(|s| s.read_project(&project_slug).ok().flatten())
        .map(|p| p.root_path)
        .ok_or_else(|| "That project is gone.".to_string())?;
    let (cfg, _) = project_doppel_config(&state, &project_slug);
    let answered = answer_text(&svc, &project_slug, &root, &cfg, &path, &blob, allow);
    notify(&app, &project_slug);
    answered
}

/// [`doppel_text_approve`] against the texts as read from `root` now; the
/// click is kept as an episode either way it was answered.
pub(crate) fn answer_text(
    svc: &DoppelService,
    slug: &str,
    root: &std::path::Path,
    cfg: &DoppelConfig,
    path: &str,
    blob: &str,
    allow: bool,
) -> Result<String, String> {
    let current = service::project_texts(root, cfg);
    let mut answered = None;
    svc.mutate(slug, |ledger, now| {
        let result = raum_core::doppel::approval::answer(ledger, &current, path, blob, allow, now);
        let changed = result.is_ok();
        answered = Some(result);
        changed
    });
    let said = answered
        .unwrap_or(Err(raum_core::doppel::approval::CHANGED_AGAIN))
        .map_err(str::to_string)?;
    learning::clicked(
        svc,
        slug,
        &format!("T{path}"),
        &format!("{path} {blob}"),
        if allow { "allow" } else { "deny" },
    );
    Ok(said)
}

/// How doppel understands a project, for the project's settings
/// (plan 25 §3.15): read-only.
#[tauri::command(async)]
pub fn doppel_understanding<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
) -> raum_core::doppel::understanding::UnderstandingView {
    let cfg = understanding::config_of(&app, &project_slug);
    understanding::view(&svc, &project_slug, &cfg)
}

/// Leave one check out of the open question (its ⋯ menu). Only removes.
#[tauri::command(async)]
pub fn doppel_check_leave_out<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    question_id: String,
    key: String,
) -> Result<(), String> {
    let left = understanding::leave_out_item(&svc, &project_slug, &question_id, &key);
    notify(&app, &project_slug);
    left
}

/// The developer said an entry of where the project stands is wrong ("Not
/// right" in the project's settings): `focus` or a commitment id.
#[tauri::command(async)]
pub fn doppel_situation_forget<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
) -> Result<(), String> {
    let forgot = forget_situation(&svc, &project_slug, &id);
    notify(&app, &project_slug);
    forgot
}

/// [`doppel_situation_forget`] without the app.
fn forget_situation(svc: &DoppelService, slug: &str, id: &str) -> Result<(), String> {
    let mut forgot = None;
    svc.mutate(slug, |ledger, _| {
        forgot = ledger.situation.forget(id);
        forgot.is_some()
    });
    let change = forgot.ok_or_else(|| "That is no longer there.".to_string())?;
    let situation = svc.ledger(slug).situation;
    let still_there = if id == raum_core::doppel::situation::FOCUS_ID {
        situation.focus.is_some()
    } else {
        situation.commitment(id).is_some()
    };
    if still_there {
        return Err(SITUATION_NOT_SAVED.to_string());
    }
    svc.post(slug, ThreadRole::Event, &change.line, None);
    Ok(())
}

/// Forget a fact or drop a probe.
#[tauri::command(async)]
pub fn doppel_knowledge_forget<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
) {
    svc.mutate(&project_slug, |ledger, _| {
        forget_knowledge(&mut ledger.knowledge, &id)
    });
    notify(&app, &project_slug);
}

/// The developer removes what doppel knows: a fact, whoever added it, or a
/// probe. Model runs can do neither of the last two.
fn forget_knowledge(knowledge: &mut Knowledge, id: &str) -> bool {
    knowledge.forget_fact(id, Origin::DeveloperTyped).is_ok() || knowledge.drop_probe(id)
}

/// Drop something doppel concluded about the developer.
#[tauri::command(async)]
pub fn doppel_lesson_forget<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
) {
    forget_lesson(&svc, &project_slug, &id);
    notify(&app, &project_slug);
}

/// Keep lesson `id` (the weekly message's ⋯ menu): it is confirmed and
/// holds whatever it rested on. Only ever called from a click.
#[tauri::command(async)]
pub fn doppel_lesson_keep<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
) -> Result<(), String> {
    let kept = learning::keep_lesson(&svc, &project_slug, &id);
    notify(&app, &project_slug);
    if kept {
        Ok(())
    } else {
        Err("That lesson is gone.".to_string())
    }
}

/// What lesson `id` rests on: the developer's own words and clicks,
/// redacted ("Show what this is based on").
#[tauri::command(async)]
pub fn doppel_lesson_evidence(
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
) -> Vec<learning::CitedView> {
    learning::lesson_evidence(&svc, &project_slug, &id)
}

/// Drop lesson `id`. The click is kept for learning.
fn forget_lesson(svc: &DoppelService, slug: &str, id: &str) {
    let mut text = None;
    svc.mutate(slug, |ledger, _| {
        text = ledger
            .lessons
            .iter()
            .find(|l| l.id == id)
            .map(|l| l.text.clone());
        ledger.forget_lesson(id)
    });
    if let Some(text) = text {
        learning::clicked(svc, slug, id, &text, "forget");
    }
}

/// Why a health check the developer typed is refused when it reads logs.
const LOG_READ_REFUSED: &str = "That command reads log lines, which can carry text from anyone, \
     so doppel does not run it as a health check. Ask doppel in the chat to count the errors \
     in that log instead.";

/// Tell doppel a fact about the project by hand, or — when `text` passes
/// probe validation and `as_probe` is set — give it a probe to run. A probe
/// the user typed is allowed straight away. `Err` says why a probe was
/// refused.
#[tauri::command(async)]
pub fn doppel_knowledge_add<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    text: String,
    as_probe: bool,
) -> Result<(), String> {
    if as_probe {
        let argv = raum_core::doppel::validate_probe(&text)?;
        if raum_core::doppel::knowledge::is_log_read(&argv) {
            return Err(LOG_READ_REFUSED.to_string());
        }
    }
    let mut stored = false;
    svc.mutate(&project_slug, |ledger, now| {
        let id = format!("{:06x}", now & 0xff_ffff);
        let before = ledger.knowledge.facts.clone();
        stored = if as_probe {
            ledger
                .knowledge
                .propose_probe(id, &text, "added by you", ProbeStatus::Allowed, now)
                .is_some()
        } else {
            // A fact doppel already had becomes the developer's.
            ledger
                .knowledge
                .learn(id, "note", &text, Origin::DeveloperTyped, now)
                .is_some()
        };
        stored || ledger.knowledge.facts != before
    });
    notify(&app, &project_slug);
    if stored {
        Ok(())
    } else if as_probe {
        Err("doppel already has that probe, or its list of probes is full".to_string())
    } else {
        Err("doppel already knows that, or its list of facts is full".to_string())
    }
}

/// Get to know the project again, in full: its docs, its agents' chats and
/// its infrastructure (a hydration). Returns once it is queued — progress
/// shows in the activity and in `knowledge.hydration`. Rejects with a
/// `RunSkip` only when it cannot run (doppel off, no harness, unknown
/// project) or is under way already.
#[tauri::command(async)]
pub fn doppel_study<R: Runtime>(app: AppHandle<R>, project_slug: String) -> Result<(), RunSkip> {
    let svc = app.state::<DoppelService>();
    svc.study(&app, &project_slug)
}

/// Update only the preferences the user edited in Settings.
#[tauri::command(async)]
pub fn doppel_configure<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppHandleState>,
    patch: DoppelPreferencesPatch,
) -> Result<(), String> {
    let harness = match patch.harness.as_deref() {
        None => None,
        Some("auto") => Some(None),
        Some(name) => Some(Some(
            HARNESSES
                .iter()
                .map(|h| h.kind())
                .find(|kind| serde_json::to_value(kind).is_ok_and(|v| v.as_str() == Some(name)))
                .ok_or_else(|| format!("doppel cannot run on {name}"))?,
        )),
    };
    update_config(&state, |cfg| {
        if let Some(harness) = harness {
            cfg.harness = harness;
        }
        cfg.research = patch.research.unwrap_or(cfg.research);
        cfg.fix = patch.fix.unwrap_or(cfg.fix);
        cfg.observe = patch.observe.unwrap_or(cfg.observe);
        cfg.auto_merge_dependabot = patch
            .auto_merge_dependabot
            .unwrap_or(cfg.auto_merge_dependabot);
        cfg.heartbeat_minutes = patch
            .heartbeat_minutes
            .map_or(cfg.heartbeat_minutes, |v| v.min(24 * 60));
        cfg.daily_run_cap = patch.daily_run_cap.map_or(cfg.daily_run_cap, |v| {
            v.min(u32::MAX / raum_core::doppel::situation::MAX_WEIGHT)
        });
        cfg.daily_strong_cap = patch.daily_strong_cap.unwrap_or(cfg.daily_strong_cap);
        cfg.daily_scout_cap = patch.daily_scout_cap.unwrap_or(cfg.daily_scout_cap);
        cfg.plan_ceiling_percent = patch
            .plan_ceiling_percent
            .map_or(cfg.plan_ceiling_percent, |v| v.min(100));
        cfg.daily_budget_cents = patch.daily_budget_cents.unwrap_or(cfg.daily_budget_cents);
        cfg.banners = patch.banners.unwrap_or(cfg.banners);
    })?;
    notify(&app, "");
    Ok(())
}

/// Allow or refuse, once, a watch or routine a committed `.raum.toml`
/// declared. The answer applies only to the exact definition shown in the inbox.
#[tauri::command(async)]
pub fn doppel_source_consent<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
    consent_hash: String,
    allow: bool,
) -> Result<(), String> {
    let (cfg, _) = project_doppel_config(&state, &project_slug);
    let found = SourceState::update(&svc.sources_path(&project_slug), |sources| {
        sources.set_consent(&cfg, &id, &consent_hash, allow)
    });
    notify(&app, &project_slug);
    if !found {
        return Err(format!(
            "The definition for `{id}` changed. Review it again before answering."
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_stops_or_removes_a_log_target_and_never_allows_one_here() {
        use raum_core::doppel::knowledge::LogTarget;
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        svc.mutate("a", |ledger, _| {
            ledger.knowledge.log_targets.push(LogTarget {
                id: "t1".into(),
                label: "fly app web".into(),
                status: ProbeStatus::Allowed,
                ..LogTarget::default()
            });
            true
        });
        let status = |svc: &DoppelService| {
            svc.ledger("a")
                .knowledge
                .log_targets
                .iter()
                .find(|t| t.id == "t1")
                .map(|t| t.status)
        };
        set_log_target(&svc, "a", "t1", LogTargetChange::Denied).unwrap();
        assert_eq!(status(&svc), Some(ProbeStatus::Denied));
        set_log_target(&svc, "a", "t1", LogTargetChange::Removed).unwrap();
        assert_eq!(status(&svc), None);
        assert!(set_log_target(&svc, "a", "t1", LogTargetChange::Removed).is_err());
        // Allowing is not something this command can be asked.
        assert!(serde_json::from_str::<LogTargetChange>("\"allowed\"").is_err());
        assert_eq!(
            serde_json::from_str::<LogTargetChange>("\"denied\"").unwrap(),
            LogTargetChange::Denied
        );
    }

    #[test]
    fn the_user_can_still_forget_a_probe() {
        let mut k = Knowledge::default();
        k.propose_probe(
            "p1".into(),
            "fly status -a web",
            "",
            ProbeStatus::Allowed,
            1,
        );
        k.learn("f1".into(), "deploy", "theirs", Origin::DeveloperTyped, 1);
        k.learn(
            "f2".into(),
            "deploy",
            "read in an issue",
            Origin::ModelFromOutsideText,
            1,
        );
        assert!(forget_knowledge(&mut k, "p1"));
        assert!(forget_knowledge(&mut k, "f1"));
        assert!(forget_knowledge(&mut k, "f2"));
        assert!(!forget_knowledge(&mut k, "p1"));
        assert!(k.probes.is_empty() && k.facts.is_empty());
    }

    #[test]
    fn return_brief_counts_what_happened_while_away() {
        use raum_core::doppel::Ledger;
        use raum_core::doppel::deps::ScoutState;
        let hour = 60 * 60 * 1000;
        let now = 1000 * hour;
        let item = |status, created: u64, updated: u64| DoppelItem {
            status,
            created_at_ms: created,
            updated_at_ms: updated,
            ..DoppelItem::default()
        };
        let mut ledger = Ledger {
            seen_at_ms: now - 50 * hour,
            items: vec![
                item(ItemStatus::Open, now - 10 * hour, now - 10 * hour),
                item(ItemStatus::Open, now - 20 * hour, now - 20 * hour),
                item(ItemStatus::Open, now - 90 * hour, now - 90 * hour),
                item(ItemStatus::Done, now - 90 * hour, now - 5 * hour),
            ],
            ..Ledger::default()
        };
        ledger.scouted.insert(
            "npm:x".into(),
            ScoutState {
                last_ms: now - hour,
                ..ScoutState::default()
            },
        );
        assert_eq!(
            return_brief(&ledger, &[], now).as_deref(),
            Some(
                "Since you were last here (2 days ago): 2 new things for you, 1 item got \
                 handled, I researched 1 dependency."
            )
        );
        // Back after a coffee: nothing to say.
        ledger.seen_at_ms = now - hour;
        assert_eq!(return_brief(&ledger, &[], now), None);
        // Away long, but nothing happened: nothing to say either.
        let quiet = Ledger {
            seen_at_ms: now - 30 * hour,
            ..Ledger::default()
        };
        assert_eq!(return_brief(&quiet, &[], now), None);
        assert_eq!(
            return_brief(&Ledger::default(), &[], now),
            None,
            "never opened"
        );
    }

    #[test]
    fn return_brief_counts_what_doppel_followed() {
        use raum_core::doppel::{DutyKind, Ledger};
        let hour = 60 * 60 * 1000;
        let now = 1000 * hour;
        let since = now - 10 * hour;
        let ledger = Ledger {
            seen_at_ms: since,
            ..Ledger::default()
        };
        let duty = |id: &str, kind, state, actor| Duty {
            id: id.into(),
            kind,
            subject: format!("{id}:x"),
            state,
            next_actor: actor,
            ..Duty::default()
        };
        let mut green = duty("a", DutyKind::Verify, DutyState::Done, Actor::Doppel);
        green.closed_at_ms = Some(now - hour);
        let mut old_green = duty("b", DutyKind::Verify, DutyState::Done, Actor::Doppel);
        old_green.closed_at_ms = Some(since - hour);
        let mut blocked = duty("c", DutyKind::Fix, DutyState::Blocked, Actor::Developer);
        blocked.actor_since_ms = now - 2 * hour;
        let mut failing = duty("ci", DutyKind::Condition, DutyState::Open, Actor::Developer);
        failing.actor_since_ms = now - 3 * hour;
        failing.observed_at_ms = now - hour;
        let mut probe = duty(
            "operations",
            DutyKind::Condition,
            DutyState::Open,
            Actor::Developer,
        );
        probe.observed_at_ms = now - hour;
        assert_eq!(
            return_brief(&ledger, &[green, old_green, blocked, failing, probe], now).as_deref(),
            Some(
                "Since you were last here (10 hours ago): 1 thing doppel followed is settled, \
                 1 needs you, 1 failure is still reported."
            )
        );
    }

    #[test]
    fn replies_and_the_check_question_count_as_unseen() {
        use raum_core::doppel::understanding::CheckQuestion;
        use raum_core::doppel::{Ledger, Probe};
        let mut ledger = Ledger {
            seen_at_ms: 100,
            ..Ledger::default()
        };
        let message = |role, at_ms| ThreadMessage {
            role,
            at_ms,
            ..ThreadMessage::default()
        };
        let thread = [
            message(ThreadRole::Doppel, 50),  // before the last visit
            message(ThreadRole::User, 150),   // the user's own
            message(ThreadRole::Event, 160),  // events ride on their card
            message(ThreadRole::Doppel, 170), // an answer they have not read
        ];
        assert_eq!(unseen(&ledger, &thread), 1);
        // The checks of one question count once, with the question.
        for id in ["a", "b"] {
            ledger.knowledge.probes.push(Probe {
                id: id.into(),
                status: ProbeStatus::Proposed,
                created_at_ms: 180,
                set: Some("q1".into()),
                ..Probe::default()
            });
        }
        ledger.knowledge.probes.push(Probe {
            id: "c".into(),
            status: ProbeStatus::Allowed,
            created_at_ms: 190,
            ..Probe::default()
        });
        assert_eq!(unseen(&ledger, &thread), 1, "not asked yet");
        ledger.understanding.question = Some(CheckQuestion {
            id: "q1".into(),
            asked_ms: 180,
            ..CheckQuestion::default()
        });
        assert_eq!(unseen(&ledger, &thread), 2);
        ledger.seen_at_ms = 200;
        assert_eq!(unseen(&ledger, &[]), 0, "seen once opened");
    }

    #[test]
    fn fix_branch_is_a_safe_slug_ending_in_the_item_id() {
        let item = |title: &str| DoppelItem {
            id: "ab12cd".into(),
            title: title.into(),
            ..DoppelItem::default()
        };
        assert_eq!(
            fix_branch(&item("Upgrade lodash (CVE-2020-8203)!")),
            "doppel/upgrade-lodash-cve-2020-8203-ab12cd"
        );
        assert_eq!(fix_branch(&item("???")), "doppel/ab12cd");
        let long = fix_branch(&item(&"word ".repeat(40)));
        assert!(long.len() <= "doppel/".len() + 40 + 1 + 6, "{long}");
        assert!(!long.contains("--"));
    }

    /// A project with a release and doppel's open question about it.
    fn asked(svc: &DoppelService) -> String {
        use raum_core::doppel::situation::ObservedRelease;
        let mut id = String::new();
        svc.mutate("p", |ledger, now| {
            let situation = &mut ledger.situation;
            situation.observe_releases(
                &[ObservedRelease {
                    tag: "v2.1.0".into(),
                    published_ms: now - 6 * DAY_MS,
                    draft: false,
                    prerelease: false,
                }],
                now,
            );
            let question = situation.next_question(now, false, 0).unwrap();
            id.clone_from(&question.id);
            situation.put_question(question);
            true
        });
        id
    }

    #[test]
    fn answer_command_rejects_stale_question() {
        use raum_core::doppel::situation::Support;
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        let id = asked(&svc);
        assert_eq!(
            svc.ledger("p")
                .situation
                .question
                .as_ref()
                .map(|q| q.id.as_str()),
            Some(id.as_str())
        );
        answer_situation(&svc, "p", &id, true).unwrap();
        let situation = svc.ledger("p").situation;
        assert_eq!(situation.question, None);
        assert!(matches!(
            situation.commitment("release").unwrap().support,
            Support::Confirmed { .. }
        ));
        let receipts = svc.thread("p", 10);
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].role, ThreadRole::Event);
        // Clicked again (a second window, a double click): refused, nothing
        // changes and nothing more is said.
        assert_eq!(
            answer_situation(&svc, "p", &id, false),
            Err("That question was already answered.".to_string())
        );
        assert!(matches!(
            svc.ledger("p")
                .situation
                .commitment("release")
                .unwrap()
                .support,
            Support::Confirmed { .. }
        ));
        assert_eq!(svc.thread("p", 10).len(), 1);
        // Neither is an id that was never asked.
        assert_eq!(
            answer_situation(&svc, "p", "nope", true),
            Err("That question was already answered.".to_string())
        );
    }

    #[test]
    fn not_right_drops_the_entry_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        asked(&svc);
        forget_situation(&svc, "p", "release").unwrap();
        let situation = svc.ledger("p").situation;
        assert!(situation.commitments.is_empty());
        assert_eq!(situation.question, None, "its question goes with it");
        let receipts = svc.thread("p", 10);
        assert_eq!(receipts.len(), 1);
        assert_eq!(
            receipts[0].text,
            "Noted: doppel will not keep track of this project's releases."
        );
        assert_eq!(
            forget_situation(&svc, "p", "release"),
            Err("That is no longer there.".to_string())
        );
        assert_eq!(svc.thread("p", 10).len(), 1);
    }
}
