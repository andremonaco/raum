//! What doppel's setup starts from: the one read its choose step needs
//! beside the reviewed saves in `policy.rs`.
//!
//! [`doppel_setup_context`] reads one scope (every project's settings, or
//! one project's own exceptions) as the review will: each field the setup
//! edits with what the scope's own file says, what is in force there and
//! where that comes from, plus what the choose step shows beside them:
//! every project's budget as saved ([`Budget`], which a draft of every
//! project's settings may change and the review lists apart), the
//! installed agents and who does which part of the work, and how full the
//! plan is. It writes nothing and grants nothing; the review
//! (`doppel_setup_preview`) stays what a save is checked against.

use std::collections::HashMap;

use raum_core::agent::AgentKind;
use raum_core::config::{DoppelConfig, DoppelOverlay, WorkStage};
use raum_core::doppel::default_observer_model;
use raum_core::doppel::harness::fix_harness;
use raum_core::doppel::policy::{
    self, Budget, Field, Preset, PresetPlan, Scope, SetBy, SetupError, Sources, Val,
};
use serde::Serialize;
use tauri::State;

use super::DoppelService;
use crate::state::AppHandleState;

/// One field the setup edits, as the scope reads it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldState {
    pub field: Field,
    /// What the scope's own file says; `None`: a project follows every
    /// project's setting (or no setup set a level).
    pub own: Option<Val>,
    /// What is in force in the scope.
    pub effective: Option<Val>,
    /// What every project's setting says: what a project's field would
    /// follow again. The same as `own` for every project's settings.
    pub every: Option<Val>,
    /// Where `effective` comes from; `None` where no level is in force.
    pub set_by: Option<SetBy>,
}

/// A part of the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleKind {
    /// Watching, triage and the chat: the cheap model.
    Triage,
    /// Investigations: the stronger agent.
    Investigate,
    /// Fixes doppel starts on its own: an agent that cannot push.
    Fix,
}

/// Who does one part of the work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRole {
    pub role: RoleKind,
    /// `None`: no installed agent can.
    pub harness: Option<AgentKind>,
    /// `None`: the harness's own default model.
    pub model: Option<String>,
    /// Another agent than the stronger one, because that one cannot run a
    /// fix that cannot push.
    pub fallback: bool,
}

/// What the setup starts from in one scope.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupContext {
    pub presets: HashMap<Preset, PresetPlan>,
    pub scope: Scope,
    /// doppel's switch, every project's.
    pub enabled: bool,
    /// Every project's settings name a level for each stage: the setup ran.
    /// Until it did, a save of every project's settings is a first setup.
    pub set_up: bool,
    /// `enabled`, the eight stages in order, then the five grants.
    pub fields: Vec<FieldState>,
    /// Every project's limits, as saved: what a draft's budget is set
    /// against, whichever scope is edited.
    pub budget: Budget,
    /// Some installed agent can run a fix that cannot push.
    pub isolated_worker: bool,
    /// Triage, investigations, fixes, in that order.
    pub roles: Vec<WorkerRole>,
    /// How full the plan window of the agent triage runs on is, as last
    /// read; `None` when unknown.
    pub plan_used_percent: Option<u32>,
}

fn not_saved(e: impl std::fmt::Display) -> SetupError {
    SetupError::NotSaved {
        message: e.to_string(),
    }
}

/// The fields of the setup, in the order the context lists them.
fn setup_fields() -> impl Iterator<Item = Field> {
    std::iter::once(Field::Enabled)
        .chain(WorkStage::ALL.map(|stage| Field::Stage { stage }))
        .chain([
            Field::Research,
            Field::ResearchWeb,
            Field::Fix,
            Field::Observe,
            Field::AutoMergeDependabot,
        ])
}

fn set_by(sources: &Sources, field: Field) -> Option<SetBy> {
    Some(match field {
        Field::Enabled => sources.enabled,
        Field::Stage { stage } => return sources.stage(stage),
        Field::Research => sources.research,
        Field::ResearchWeb => sources.research_web,
        Field::Fix => sources.fix,
        Field::Observe => sources.observe,
        Field::AutoMergeDependabot => sources.auto_merge_dependabot,
    })
}

/// Each field of every project's settings (`project` `false`), or of a
/// project's own with `local` and `repo` its files.
fn fields(
    global: &DoppelConfig,
    local: Option<&DoppelOverlay>,
    repo: Option<&DoppelOverlay>,
    project: bool,
) -> Vec<FieldState> {
    let (cfg, sources) = policy::resolve(global, local, repo);
    setup_fields()
        .map(|field| FieldState {
            field,
            own: if project {
                policy::own_project(local, field)
            } else {
                policy::own_global(global, field)
            },
            effective: policy::in_force(&cfg, field),
            every: policy::in_force(global, field),
            set_by: set_by(&sources, field),
        })
        .collect()
}

/// Who does what: triage on `triage`, investigations on `strong`, fixes on
/// an agent that cannot push, `strong` where it can (`fix_harness`, as
/// `dispatch::worker_for` picks for a fix doppel starts on its own).
fn roles(
    cfg: &DoppelConfig,
    triage: Option<AgentKind>,
    strong: Option<AgentKind>,
    installed: &[AgentKind],
) -> Vec<WorkerRole> {
    let triage_model = triage
        .and_then(|k| {
            cfg.model_for(k)
                .cloned()
                .or_else(|| default_observer_model(k))
        })
        .map(|m| m.model);
    let fixer = fix_harness(strong, installed).map(|h| h.kind());
    vec![
        WorkerRole {
            role: RoleKind::Triage,
            harness: triage,
            model: triage_model,
            fallback: false,
        },
        WorkerRole {
            role: RoleKind::Investigate,
            harness: strong,
            model: cfg.strong.model.clone(),
            fallback: false,
        },
        WorkerRole {
            role: RoleKind::Fix,
            harness: fixer,
            // The stronger agent's model is pinned for that agent only.
            model: fixer
                .filter(|k| Some(*k) == strong)
                .and(cfg.strong.model.clone()),
            fallback: fixer.is_some() && fixer != strong,
        },
    ]
}

// ---- IPC -----------------------------------------------------------------------

/// What the setup starts from for every project (`project_slug` `None`) or
/// for one project's own exceptions. Refuses as the review would: a
/// project that is gone, a settings file or ledger that does not read.
#[tauri::command(async)]
pub fn doppel_setup_context(
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    project_slug: Option<String>,
) -> Result<SetupContext, SetupError> {
    let installed = super::dispatch::installed_harnesses();
    let isolated_worker = fix_harness(None, &installed).is_some();
    let scope = match project_slug {
        Some(slug) => Scope::Project { slug },
        None => Scope::Global,
    };
    let (global, local, repo) = {
        let store = state.config_store.lock().map_err(not_saved)?;
        let global =
            super::policy::read_global(&store).map_err(|file| SetupError::Unreadable { file })?;
        match &scope {
            Scope::Global => (global, None, None),
            Scope::Project { slug } => {
                let now = super::policy::read_in(&store, &svc, slug, isolated_worker);
                if now.input.live.unknown_project {
                    return Err(SetupError::UnknownProject);
                }
                if let Some(file) = now.input.live.unreadable {
                    return Err(SetupError::Unreadable { file });
                }
                (global, now.input.local, now.input.repo)
            }
        }
    };
    let (cfg, _) = policy::resolve(&global, local.as_ref(), repo.as_ref());
    // Without the config lock: `project_default` takes it.
    let default = match &scope {
        Scope::Global => None,
        Scope::Project { slug } => super::project_default(&state, slug),
    };
    let triage = super::service::resolve_observer_harness(&cfg, default);
    let strong = super::service::resolve_strong_harness(&cfg, default);
    let plan_used_percent = svc
        .plan_use(triage)
        .map(|used| (used * 100.0).round() as u32);
    let presets = [Preset::TellMe, Preset::GetItReady, Preset::HandleIt]
        .into_iter()
        .map(|preset| {
            let plan = match scope {
                Scope::Global => preset.plan(&global, global.lifecycle.is_none()),
                Scope::Project { .. } => preset.plan(&cfg, false),
            };
            (preset, plan)
        })
        .collect();
    Ok(SetupContext {
        presets,
        fields: fields(
            &global,
            local.as_ref(),
            repo.as_ref(),
            matches!(scope, Scope::Project { .. }),
        ),
        scope,
        enabled: global.enabled,
        set_up: global.lifecycle.is_some(),
        budget: Budget::of(&global),
        isolated_worker,
        roles: roles(&cfg, triage, strong, &installed),
        plan_used_percent,
    })
}

#[cfg(test)]
mod tests {
    use raum_core::config::{Autonomy, Level, LifecycleOverlay};
    use raum_core::doppel::harness::HARNESSES;

    use super::*;

    fn field(fields: &[FieldState], field: Field) -> &FieldState {
        fields.iter().find(|f| f.field == field).unwrap()
    }

    const BUILD: Field = Field::Stage {
        stage: WorkStage::Build,
    };

    #[test]
    fn every_projects_settings_before_the_setup_name_no_level() {
        let global = DoppelConfig::default();
        let fields = fields(&global, None, None, false);
        // The switch, eight stages, five grants, in that order.
        assert_eq!(fields.len(), 14);
        assert_eq!(fields[0].field, Field::Enabled);
        assert_eq!(fields[13].field, Field::AutoMergeDependabot);
        let build = field(&fields, BUILD);
        assert_eq!(
            (build.own, build.effective, build.set_by),
            (None, None, None)
        );
        let research = field(&fields, Field::Research);
        assert_eq!(research.own, Some(Val::Autonomy(Autonomy::Ask)));
        assert_eq!(research.effective, research.own);
        assert_eq!(research.set_by, Some(SetBy::Global));
    }

    #[test]
    fn a_projects_own_field_is_told_apart_from_the_one_it_follows() {
        let global = DoppelConfig {
            lifecycle: Some(Preset::GetItReady.levels()),
            research: Autonomy::Auto,
            ..DoppelConfig::default()
        };
        let local = DoppelOverlay {
            lifecycle: Some(LifecycleOverlay {
                build: Some(Level::Handle),
                ..LifecycleOverlay::default()
            }),
            fix: Some(Autonomy::Off),
            ..DoppelOverlay::default()
        };
        let fields = fields(&global, Some(&local), None, true);
        let build = field(&fields, BUILD);
        assert_eq!(build.own, Some(Val::Level(Level::Handle)));
        assert_eq!(build.effective, Some(Val::Level(Level::Handle)));
        assert_eq!(build.every, Some(Val::Level(Level::Prepare)));
        assert_eq!(build.set_by, Some(SetBy::Project));
        // Not set here: follows every project's.
        let research = field(&fields, Field::Research);
        assert_eq!(research.own, None);
        assert_eq!(research.effective, Some(Val::Autonomy(Autonomy::Auto)));
        assert_eq!(research.set_by, Some(SetBy::Global));
        let fix = field(&fields, Field::Fix);
        assert_eq!(fix.own, Some(Val::Autonomy(Autonomy::Off)));
        assert_eq!(fix.every, Some(Val::Autonomy(Autonomy::Ask)));
    }

    #[test]
    fn the_repository_lowers_what_is_in_force_not_what_the_project_says() {
        let global = DoppelConfig {
            lifecycle: Some(Preset::HandleIt.levels()),
            ..DoppelConfig::default()
        };
        let repo = DoppelOverlay {
            lifecycle: Some(LifecycleOverlay {
                build: Some(Level::Tell),
                ..LifecycleOverlay::default()
            }),
            ..DoppelOverlay::default()
        };
        let fields = fields(&global, None, Some(&repo), true);
        let build = field(&fields, BUILD);
        assert_eq!(build.own, None);
        assert_eq!(build.effective, Some(Val::Level(Level::Tell)));
        assert_eq!(build.every, Some(Val::Level(Level::Handle)));
        assert_eq!(build.set_by, Some(SetBy::Repo));
    }

    #[test]
    fn fixes_run_on_an_agent_that_cannot_push_and_say_so_when_it_is_another() {
        let cfg = DoppelConfig::default();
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
        if let Some(&other) = others.first() {
            let roles = roles(&cfg, Some(other), Some(other), &all);
            assert_eq!(roles[0].role, RoleKind::Triage);
            assert_eq!(roles[0].harness, Some(other));
            let fix = &roles[2];
            assert_eq!(fix.role, RoleKind::Fix);
            assert!(fix.harness.is_some_and(|k| isolated.contains(&k)));
            assert!(fix.fallback);
            // Nothing that can is installed: no agent, no fallback.
            let none = super::roles(&cfg, Some(other), Some(other), &others);
            assert_eq!(none[2].harness, None);
            assert!(!none[2].fallback);
        }
        if let Some(&own) = isolated.first() {
            let roles = roles(&cfg, Some(own), Some(own), &all);
            assert_eq!(roles[2].harness, Some(own));
            assert!(!roles[2].fallback);
        }
    }
}
