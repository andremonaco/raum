//! The shared action decision (`raum_core::doppel::policy`) on what the
//! files, the ledger and this machine say now, and the setup's reviewed
//! saves.
//!
//! [`read_in`] reads one project afresh: the global `[doppel]`, the
//! project's own, the committed `.raum.toml` (one that is there but does
//! not read, or has a key that does not, holds everything), the ledger and
//! whether an agent that cannot push is installed; [`now`] adds the budget
//! and the plan. Automatic entry points ask it right before they act,
//! beside their own guards: [`auto_fix_hold`] before a fix starts on its
//! own and again before its session launches (`dispatch.rs`),
//! [`read_logs_now`] before each log read (`duties/operate.rs`). The chat's "what do you handle?" reads `now(..).view().lines()`.
//!
//! A setup edit is reviewed first ([`doppel_setup_preview`]) and saved only
//! with the revision of that review ([`doppel_setup_apply`]): read,
//! reviewed again, compared and written under the config lock, so nothing
//! changes in between. A review nothing would change saves nothing. A draft
//! of every project's settings may also set the budget (the plan threshold
//! and the daily spending limit); a project's own exceptions may not.

use std::io::ErrorKind;
use std::path::Path;

use raum_core::agent::AgentKind;
use raum_core::config::{Autonomy, DoppelConfig};
use raum_core::doppel::model::PushAuthority;
use raum_core::doppel::policy::{
    self, Action, Approval, Context, Decision, EffectiveView, Live, ProjectInput, PushBy, Scope,
    SetBy, SetupDraft, SetupError, SetupInputs, SetupPreview, SetupReceipt, Sources, Subject,
};
use raum_core::doppel::{DoppelItem, Ledger, WATCH_LOGS};
use raum_core::{ConfigStore, StoreError};
use tauri::{AppHandle, Runtime, State};
use tracing::warn;

use super::DoppelService;
use crate::state::AppHandleState;

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;

// ---- reading -----------------------------------------------------------------

/// A settings file that is absent is fine; one that is there must read,
/// each key that decides what doppel may do included: the lenient read
/// drops such a key, and the setting above it would take over in silence.
fn file_reads(path: &Path) -> bool {
    match std::fs::read_to_string(path) {
        Ok(raw) => policy::unreadable_keys(&raw).is_ok_and(|bad| bad.is_empty()),
        Err(e) => e.kind() == ErrorKind::NotFound,
    }
}

/// The global `[doppel]` as read now, or the file that does not read.
pub(super) fn read_global(store: &ConfigStore) -> Result<DoppelConfig, SetBy> {
    let cfg = store.read_config().map_err(|_| SetBy::Global)?.doppel;
    if file_reads(&store.root.join("config.toml")) {
        Ok(cfg)
    } else {
        Err(SetBy::Global)
    }
}

/// One project's own files as read now: its `[doppel]`, the committed one,
/// and which of them does not read.
fn read_project(store: &ConfigStore, slug: &str) -> ProjectInput {
    let mut input = ProjectInput {
        slug: slug.to_string(),
        ..ProjectInput::default()
    };
    let project = match store.read_project(slug) {
        Ok(Some(project)) => project,
        Ok(None) | Err(StoreError::InvalidSlug(_)) => {
            input.live.unknown_project = true;
            return input;
        }
        Err(_) => {
            input.live.unreadable = Some(SetBy::Project);
            return input;
        }
    };
    let root = project.root_path;
    input.name = project.name;
    // `read_project` validated the slug.
    if !file_reads(&store.root.join("projects").join(slug).join("project.toml")) {
        input.live.unreadable = Some(SetBy::Project);
    }
    input.local = project.doppel;
    match super::publish::current_overlay(store, &root) {
        Ok(repo) if file_reads(&root.join(".raum.toml")) => input.repo = repo,
        _ => input.live.unreadable = input.live.unreadable.or(Some(SetBy::Repo)),
    }
    input
}

/// The project's ledger as read now, its switch put into `input`. One that
/// cannot be read holds everything, as a settings file that does not read.
fn read_ledger(svc: &DoppelService, input: &mut ProjectInput) -> Option<Ledger> {
    if input.live.unknown_project {
        return None;
    }
    match svc.store().try_load_ledger(&input.slug) {
        Ok(ledger) => {
            input.live.ledger_paused = ledger.paused;
            Some(ledger)
        }
        Err(e) => {
            warn!(
                project = %input.slug,
                error = %e,
                "doppel: the ledger does not read; nothing runs on its own"
            );
            input.live.unreadable = input.live.unreadable.or(Some(SetBy::Ledger));
            None
        }
    }
}

/// What one project's decisions read, as it was read.
#[derive(Debug)]
pub(crate) struct Now {
    /// The project's own files, and what holds everything there.
    pub input: ProjectInput,
    /// The settings in force there.
    pub cfg: DoppelConfig,
    /// Where each comes from.
    pub sources: Sources,
    /// `None` when the project is gone or its ledger does not read.
    pub ledger: Option<Ledger>,
}

impl Now {
    /// Nothing reads: every decision waits.
    fn unreadable(slug: &str) -> Self {
        Self {
            input: ProjectInput {
                slug: slug.to_string(),
                live: Live {
                    unreadable: Some(SetBy::Global),
                    ..Live::default()
                },
                ..ProjectInput::default()
            },
            cfg: DoppelConfig::default(),
            sources: Sources::default(),
            ledger: None,
        }
    }

    pub(crate) fn context(&self) -> Context<'_> {
        Context {
            cfg: &self.cfg,
            sources: &self.sources,
            live: self.input.live,
        }
    }

    pub(crate) fn decide(&self, action: Action, subject: &Subject) -> Decision {
        policy::decide(action, subject, &self.context())
    }

    pub(crate) fn view(&self) -> EffectiveView {
        policy::view(&self.context())
    }

    /// Card `id` as read.
    pub(crate) fn card(&self, id: &str) -> Option<&DoppelItem> {
        self.ledger.as_ref()?.items.iter().find(|i| i.id == id)
    }
}

/// Everything one project's decisions read, without the budget and the
/// plan. `isolated_worker`: some installed agent can run a fix that cannot
/// push (`dispatch::isolated_worker_installed`).
pub(crate) fn read_in(
    store: &ConfigStore,
    svc: &DoppelService,
    slug: &str,
    isolated_worker: bool,
) -> Now {
    let (global, global_unreadable) = match read_global(store) {
        Ok(global) => (global, false),
        Err(_) => (DoppelConfig::default(), true),
    };
    let mut input = read_project(store, slug);
    if global_unreadable {
        input.live.unreadable = Some(SetBy::Global);
    }
    input.live.isolated_worker = isolated_worker;
    let ledger = read_ledger(svc, &mut input);
    let (cfg, sources) = policy::resolve(&global, input.local.as_ref(), input.repo.as_ref());
    Now {
        input,
        cfg,
        sources,
        ledger,
    }
}

/// [`read_in`] from the app's state, with the budget and the plan of the
/// stronger agent: what the inbox and the chat show.
pub(crate) fn now(state: &AppHandleState, svc: &DoppelService, slug: &str) -> Now {
    let isolated = super::dispatch::isolated_worker_installed();
    let read = state
        .config_store
        .lock()
        .ok()
        .map(|store| read_in(&store, svc, slug, isolated));
    let mut now = read.unwrap_or_else(|| Now::unreadable(slug));
    // Without the config lock: both take it themselves.
    let harness =
        super::service::resolve_strong_harness(&now.cfg, super::project_default(state, slug));
    spending(&mut now, state, svc, harness);
    now
}

/// The day's budget, and the plan of `harness`, into `now`.
fn spending(
    now: &mut Now,
    state: &AppHandleState,
    svc: &DoppelService,
    harness: Option<AgentKind>,
) {
    now.input.live.budget_spent = svc.budget_spent(state, &now.cfg);
    now.input.live.backing_off = svc.backing_off(&now.cfg, harness);
}

// ---- what the items say ------------------------------------------------------

/// What card `item` says about `action` on it: its stage, where it came
/// from, what the owner said, who pushed its fix. A fix the owner took
/// over holds its push and merge, not a later attempt of doppel's own.
pub(crate) fn subject_for(action: Action, item: &DoppelItem) -> Subject {
    let code_out = matches!(action, Action::Push | Action::MergeFix);
    Subject {
        outside: item.outside_input,
        web_informed: item.research_is_outside(),
        declined: item.fix_declined,
        not_now: item.fix_not_now,
        taken_over: code_out && (item.fix_taken_over || item.fix_handed_over),
        push: code_out.then(|| push_by(item)),
        ..Subject::stage(item.work_stage())
    }
}

/// Who pushed `item`'s fix, by raum's receipt.
fn push_by(item: &DoppelItem) -> PushBy {
    match item.fix_push_receipt.as_ref().map(|r| r.authority) {
        Some(PushAuthority::Automatic) => PushBy::Automatic,
        Some(PushAuthority::Owner) => PushBy::Owner,
        Some(PushAuthority::Unknown) | None => PushBy::Unknown,
    }
}

// ---- automatic steps -----------------------------------------------------------

/// Why doppel may not start a fix of card `item_id` on its own now, by the
/// shared decision on what the files, the ledger and this machine say now;
/// `None` when it may. `runs_on`: the agent the fix runs on, whose plan
/// counts. Beside `dispatch::auto_fix_refusal` and
/// `DoppelService::may_auto_fix`, never instead of them.
pub(crate) fn auto_fix_hold(
    state: &AppHandleState,
    svc: &DoppelService,
    slug: &str,
    item_id: &str,
    runs_on: Option<AgentKind>,
) -> Option<String> {
    let isolated = super::dispatch::isolated_worker_installed();
    let mut now = match state.config_store.lock() {
        Ok(store) => read_in(&store, svc, slug, isolated),
        Err(_) => Now::unreadable(slug),
    };
    spending(&mut now, state, svc, runs_on);
    fix_hold(&now, item_id)
}

/// [`auto_fix_hold`] on what was read.
fn fix_hold(now: &Now, item_id: &str) -> Option<String> {
    let Some(item) = now.card(item_id) else {
        return Some("the card is gone".to_string());
    };
    now.decide(Action::Fix, &subject_for(Action::Fix, item))
        .refusal()
}

/// The shared decision on reading log target `target_id` on its own now,
/// by the ledger as read now: the owner's answer on exactly that target,
/// the project's switch, the logs watch. The settings in force were read
/// when the beat began, and `duties::follow` stops every read of a beat
/// they do not allow; this adds what can change between its reads.
pub(crate) fn read_logs_now(ledger: &Ledger, target_id: &str) -> Decision {
    let target = ledger
        .knowledge
        .log_targets
        .iter()
        .find(|t| t.id == target_id);
    // What the beat's settings were found to allow: on, observing.
    let beat = DoppelConfig {
        enabled: true,
        observe: Autonomy::Ask,
        ..DoppelConfig::default()
    };
    observed(
        Action::ReadLogs,
        &beat,
        ledger,
        Approval::of_target(target),
        WATCH_LOGS,
    )
}

/// The shared decision on a read-only check (`Action::Probe`,
/// `Action::ReadLogs`) the owner answered `approval`, with the settings
/// `cfg` in force and `ledger` as read, under `watch`.
pub(crate) fn observed(
    action: Action,
    cfg: &DoppelConfig,
    ledger: &Ledger,
    approval: Approval,
    watch: &str,
) -> Decision {
    let sources = Sources::default();
    let live = Live {
        ledger_paused: ledger.paused,
        ..Live::default()
    };
    let muted = if cfg.is_muted(watch) {
        Some(SetBy::Global)
    } else if ledger.switched_off(watch) {
        Some(SetBy::Ledger)
    } else {
        None
    };
    let subject = Subject {
        approval: Some(approval),
        muted,
        ..Subject::default()
    };
    policy::decide(
        action,
        &subject,
        &Context {
            cfg,
            sources: &sources,
            live,
        },
    )
}

// ---- reviewed saves --------------------------------------------------------------

fn not_saved(e: impl std::fmt::Display) -> SetupError {
    SetupError::NotSaved {
        message: e.to_string(),
    }
}

/// Everything a review of `scope` reads, now: the global `[doppel]` and
/// every project it affects (all of them for every project's settings, the
/// one for its own exceptions), each with its files, its ledger and this
/// machine. The budget and the plan are left out: they change by the
/// minute, and the review is of the settings.
fn inputs(
    store: &ConfigStore,
    svc: &DoppelService,
    scope: &Scope,
    isolated_worker: bool,
) -> Result<SetupInputs, SetupError> {
    let global = read_global(store).map_err(|file| SetupError::Unreadable { file })?;
    let slugs = match scope {
        Scope::Global => store.list_project_slugs().map_err(not_saved)?,
        Scope::Project { slug } => vec![slug.clone()],
    };
    let mut projects = Vec::new();
    for slug in slugs {
        let mut input = read_project(store, &slug);
        if matches!(scope, Scope::Global) && input.live.unknown_project {
            continue;
        }
        input.live.isolated_worker = isolated_worker;
        read_ledger(svc, &mut input);
        projects.push(input);
    }
    Ok(SetupInputs { global, projects })
}

/// The review of `draft` as everything reads now.
fn preview_in(
    store: &ConfigStore,
    svc: &DoppelService,
    draft: &SetupDraft,
    isolated_worker: bool,
) -> Result<SetupPreview, SetupError> {
    policy::preview(draft, &inputs(store, svc, &draft.scope, isolated_worker)?)
}

/// Save `draft` if its review now has `revision`: anything it showed that
/// changed since makes it [`SetupError::Stale`], and nothing is written.
/// The caller holds the config lock across all of it.
fn apply_in(
    store: &ConfigStore,
    svc: &DoppelService,
    draft: &SetupDraft,
    revision: &str,
    isolated_worker: bool,
) -> Result<SetupReceipt, SetupError> {
    let review = preview_in(store, svc, draft, isolated_worker)?;
    if review.revision != revision {
        return Err(SetupError::Stale);
    }
    if review.unchanged {
        return Ok(SetupReceipt {
            scope: review.scope,
            changes: Vec::new(),
            budget: Vec::new(),
            unchanged: true,
        });
    }
    match &review.scope {
        Scope::Global => {
            // Every other key of `config.toml` as it was read, under the
            // same lock: only the reviewed fields and limits change.
            let mut cfg = store.read_config().map_err(not_saved)?;
            policy::apply_global(&mut cfg.doppel, &review.changes);
            policy::apply_budget(&mut cfg.doppel, &review.budget);
            store.write_config(&cfg).map_err(not_saved)?;
        }
        Scope::Project { slug } => {
            // The review read the slug as a project's: it is a valid one.
            let path = store.root.join("projects").join(slug).join("project.toml");
            let raw = std::fs::read_to_string(&path).map_err(not_saved)?;
            let text = policy::apply_project_toml(&raw, &review.changes)
                .map_err(|message| SetupError::NotSaved { message })?;
            raum_core::atomic_write(&path, text.as_bytes()).map_err(not_saved)?;
            // A file the project no longer reads from goes back as it was.
            if !matches!(store.read_project(slug), Ok(Some(_))) {
                raum_core::atomic_write(&path, raw.as_bytes()).map_err(not_saved)?;
                return Err(not_saved("project.toml would no longer read"));
            }
        }
    }
    Ok(SetupReceipt {
        scope: review.scope,
        changes: review.changes,
        budget: review.budget,
        unchanged: false,
    })
}

// ---- IPC -----------------------------------------------------------------------

/// Review a setup draft: the typed diff of its one scope, what it means in
/// each project it affects, and the revision a save must present.
#[tauri::command(async)]
pub fn doppel_setup_preview(
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    draft: SetupDraft,
) -> Result<SetupPreview, SetupError> {
    let isolated = super::dispatch::isolated_worker_installed();
    let store = state.config_store.lock().map_err(not_saved)?;
    preview_in(&store, &svc, &draft, isolated)
}

/// Save exactly the draft the owner reviewed, if what the review showed is
/// still so (`revision`); otherwise nothing is written and the answer is
/// to review again. Saving an unchanged review writes nothing. Switching
/// doppel on here starts getting to know the projects, as the switch does.
#[tauri::command(async)]
pub fn doppel_setup_apply<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    draft: SetupDraft,
    revision: String,
) -> Result<SetupReceipt, SetupError> {
    let isolated = super::dispatch::isolated_worker_installed();
    let receipt = {
        let store = state.config_store.lock().map_err(not_saved)?;
        apply_in(&store, &svc, &draft, &revision, isolated)?
    };
    if receipt.unchanged {
        return Ok(receipt);
    }
    let switched_on = receipt
        .changes
        .iter()
        .any(|c| c.field == policy::Field::Enabled && c.after.own == Some(policy::Val::Bool(true)));
    if switched_on {
        for slug in svc.hydration_candidates(&app) {
            svc.hydrate_soon(&app, &slug);
        }
    }
    match &receipt.scope {
        // Every open project view shows it; an empty slug means "all".
        Scope::Global => super::notify(&app, ""),
        Scope::Project { slug } => super::notify(&app, slug),
    }
    Ok(receipt)
}
