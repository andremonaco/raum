//! When doppel ran and when it did not (`raum_core::doppel::runtime`). The
//! heartbeat marks doppel alive every tick; quitting raum records the quit
//! and what it cut off, and stops every process doppel started
//! ([`super::process::kill_all_groups`]); the next start turns the span in
//! between into one stored gap, and the first beat after it publishes what
//! the quit left owed on fixes and lines ([`owed`]).

use std::collections::HashSet;

use raum_core::config::DoppelConfig;
use raum_core::doppel::duty::evolve::{self, STEP_EXPLORING};
use raum_core::doppel::runtime::{
    CaughtUp, CaughtUpKind, Interrupted, KEY_ALIVE, KEY_INTERRUPTED, KEY_QUIT, RoutineSlot,
    RuntimeGap, caught_up, closed_gap,
};
use raum_core::doppel::sources::{SourceState, SourceStatus, routine_status};
use raum_core::doppel::{
    ActivityKind, ConventionState, DoppelStore, DutyFilter, DutyKind, Ledger, ThreadRole,
};
use tauri::{AppHandle, Manager, Runtime};
use tracing::{debug, info, warn};

use super::publish::PublishKind;
use super::service::{DoppelService, Research, emit_changed, skip_text};

/// What the start found of the last run.
#[derive(Debug, Default)]
pub(super) struct Started {
    /// The span doppel did not run, stored; `None` for a first start or a
    /// short restart.
    pub(super) gap: Option<RuntimeGap>,
    /// What the last quit cut off, whatever the length of the gap.
    pub(super) interrupted: Vec<Interrupted>,
}

/// doppel starts: store the gap since it last ran, if there is one worth
/// telling, and take what the last quit cut off. From here on doppel is
/// alive.
pub(super) fn begin(store: &DoppelStore, now: u64) -> Started {
    let interrupted: Vec<Interrupted> = store
        .runtime_get(KEY_INTERRUPTED)
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    let alive = store.runtime_ms(KEY_ALIVE);
    let quit = store.runtime_ms(KEY_QUIT);
    let gap = closed_gap(alive, quit, now).and_then(|(from_ms, to_ms, clean)| {
        let mut gap = RuntimeGap {
            id: 0,
            from_ms,
            to_ms,
            clean,
            interrupted: interrupted.clone(),
            caught_up: Vec::new(),
        };
        match store.record_gap(&gap) {
            Ok(id) => {
                gap.id = id;
                info!(from_ms, to_ms, clean, "doppel: was not running");
                Some(gap)
            }
            Err(e) => {
                warn!(error = %e, "doppel: recording when it was not running failed");
                None
            }
        }
    });
    let now = now.to_string();
    if let Err(e) = store.runtime_set(&[(KEY_ALIVE, Some(&now)), (KEY_INTERRUPTED, None)]) {
        warn!(error = %e, "doppel: marking the start failed");
    }
    Started { gap, interrupted }
}

/// The heartbeat ticked: doppel is running.
pub(super) fn mark_alive(store: &DoppelStore, now: u64) {
    if let Err(e) = store.runtime_set(&[(KEY_ALIVE, Some(&now.to_string()))]) {
        warn!(error = %e, "doppel: marking it alive failed");
    }
}

/// raum quits: record when, and what doppel was doing then.
pub(super) fn record_stop(store: &DoppelStore, running: Vec<Interrupted>, now: u64) {
    let running = serde_json::to_string(&running).unwrap_or_else(|_| "[]".into());
    let now = now.to_string();
    if let Err(e) = store.runtime_set(&[(KEY_QUIT, Some(&now)), (KEY_INTERRUPTED, Some(&running))])
    {
        warn!(error = %e, "doppel: recording the quit failed");
    }
}

/// What to do about one thing the last quit cut off. Looks, studies,
/// scouts, reflections and duty steps are only listed (in the gap's
/// `interrupted`): the next beat does them again when they are still due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CutOff {
    /// An investigation the developer asked for, with no report yet:
    /// started again, once, as theirs.
    Rerun {
        project: String,
        item_id: String,
        title: String,
    },
    /// A fix whose worktree and session were being made: said on its card,
    /// never retried by itself.
    Fix {
        project: String,
        item_id: String,
        title: String,
    },
}

impl CutOff {
    fn caught_up(&self, at_ms: u64) -> CaughtUp {
        let (what, project, item_id, title) = match self {
            Self::Rerun {
                project,
                item_id,
                title,
            } => (CaughtUpKind::Research, project, item_id, title),
            Self::Fix {
                project,
                item_id,
                title,
            } => (CaughtUpKind::Fix, project, item_id, title),
        };
        CaughtUp {
            project: project.clone(),
            what,
            due_ms: at_ms,
            note: title.clone(),
            id: Some(item_id.clone()),
        }
    }
}

/// What to do about `interrupted`, read against each project's ledger now.
/// One entry per card, however often it was listed.
pub(super) fn cut_offs(
    interrupted: &[Interrupted],
    ledger_of: impl Fn(&str) -> Ledger,
) -> Vec<CutOff> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for cut in interrupted {
        let Some(item_id) = cut.activity.item_id.as_deref() else {
            continue;
        };
        if !matches!(
            cut.activity.kind,
            ActivityKind::Researching | ActivityKind::StartingFix
        ) || !seen.insert((cut.project.clone(), cut.activity.kind, item_id.to_string()))
        {
            continue;
        }
        let ledger = ledger_of(&cut.project);
        let Some(item) = ledger.items.iter().find(|i| i.id == item_id) else {
            continue;
        };
        let (project, item_id, title) = (cut.project.clone(), item.id.clone(), item.title.clone());
        match cut.activity.kind {
            ActivityKind::Researching
                if item.research_requested && item.research.is_none() && item.status.is_live() =>
            {
                out.push(CutOff::Rerun {
                    project,
                    item_id,
                    title,
                });
            }
            ActivityKind::StartingFix => out.push(CutOff::Fix {
                project,
                item_id,
                title,
            }),
            _ => {}
        }
    }
    out
}

/// What came due in `projects` while doppel did not run (`gap`), read from
/// their ledgers, duties and routine baselines. Nothing is written here.
pub(super) fn gather(
    svc: &DoppelService,
    projects: &[(String, DoppelConfig)],
    gap: &RuntimeGap,
    offset_secs: i32,
) -> Vec<CaughtUp> {
    let mut found = Vec::new();
    for (slug, cfg) in projects {
        let ledger = svc.ledger(slug);
        let duties = svc.store().duties(slug, DutyFilter::Live);
        let state = SourceState::load(&svc.sources_path(slug));
        let routines: Vec<RoutineSlot> = cfg
            .routines
            .iter()
            .filter_map(|routine| {
                // Only one that fires: allowed, not muted, readable.
                if routine_status(cfg, routine, &state).0 != SourceStatus::Active {
                    return None;
                }
                let schedule = routine.check().ok()?;
                let run = state.routines.get(&routine.id())?;
                Some(RoutineSlot {
                    name: routine.name.trim().to_string(),
                    schedule,
                    since_ms: run.since_ms,
                })
            })
            .collect();
        found.extend(caught_up(
            slug,
            &ledger,
            &duties,
            &routines,
            gap.from_ms,
            gap.to_ms,
            offset_secs,
        ));
    }
    found
}

/// An exploration the developer clicked was running when raum quit: after a
/// restart nothing runs, so each one still marked as exploring (and last
/// changed before this start) goes back for the next click. Returns how
/// many.
pub(super) fn release_explorations(svc: &DoppelService, slug: &str, started_ms: u64) -> usize {
    let stuck: Vec<String> = svc
        .store()
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .filter(|d| {
            d.kind == DutyKind::Evolve && d.step == STEP_EXPLORING && d.updated_at_ms < started_ms
        })
        .map(|d| d.id)
        .collect();
    let mut released = 0;
    for id in stuck {
        let changed = svc.store().update_duty(slug, &id, started_ms, |d| {
            if d.step != STEP_EXPLORING {
                return false;
            }
            evolve::explore_failed(d, "raum quit while it ran", started_ms);
            true
        });
        match changed {
            Ok(Some(_)) => released += 1,
            Ok(None) => {}
            Err(e) => warn!(project = slug, error = %e, "doppel: releasing an exploration failed"),
        }
    }
    released
}

/// Catch up after a start (`started`, from [`begin`]), before the first
/// tick. Every active project: what came due in the gap is listed on the
/// gap (duties are not touched: the first beat advances them as always,
/// and paid work that follows goes through the budget gates as ever),
/// routines that fell into it get their late line when they fire, and
/// explorations cut off go back for a click. What the quit cut off: an
/// investigation the developer asked for is started again once; a fix
/// being started is said on its card; the rest is listed.
pub(super) fn catch_up<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    projects: &[(String, DoppelConfig)],
    started: Started,
    now: u64,
) {
    let cut = cut_offs(&started.interrupted, |slug| svc.ledger(slug));
    if let Some(mut gap) = started.gap {
        let offset = super::watch::local_utc_offset();
        gap.caught_up = gather(svc, projects, &gap, offset);
        gap.caught_up
            .extend(cut.iter().map(|c| c.caught_up(gap.from_ms)));
        if let Err(e) = svc.store().update_gap(gap.id, &gap) {
            warn!(error = %e, "doppel: recording what came due while closed failed");
        }
    }
    for (slug, _) in projects {
        if release_explorations(svc, slug, now) > 0 {
            emit_changed(app, slug);
        }
    }
    for c in cut {
        match c {
            CutOff::Fix {
                project,
                item_id,
                title,
            } => {
                svc.post(
                    &project,
                    ThreadRole::Event,
                    &format!("Starting the fix for \"{title}\" was cut off when raum quit."),
                    Some(&item_id),
                );
                emit_changed(app, &project);
            }
            CutOff::Rerun {
                project,
                item_id,
                title,
            } => {
                // Said at once: a run the developer asked for is not held
                // back by the budget, so it starts unless doppel is off or
                // busy with that card, which is said after it.
                svc.post(
                    &project,
                    ThreadRole::Event,
                    &format!(
                        "The investigation of \"{title}\" was cut off when raum quit; \
                         I started it again."
                    ),
                    Some(&item_id),
                );
                emit_changed(app, &project);
                let (svc, app) = (svc.clone(), app.clone());
                tauri::async_runtime::spawn(async move {
                    let research = Research::Item(item_id.clone());
                    if let Err(skip) = svc.research(&app, &project, research, true).await {
                        debug!(project = %project, ?skip, "doppel: rerun did not start");
                        svc.post(
                            &project,
                            ThreadRole::Event,
                            &format!("It did not start again: {}.", skip_text(skip)),
                            Some(&item_id),
                        );
                        emit_changed(&app, &project);
                    }
                });
            }
        }
    }
}

/// What raum still owes on a fix or a line after a start. Quitting kills a
/// review in flight (the gate loads it as interrupted, and only the
/// publisher asks for a new one), a push may have reached the remote with
/// no pull request after it, and a fix's session keeps running in tmux and
/// may have finished while raum was closed: its turn's end was never seen.
/// Nothing else calls the publisher for those.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Owed {
    /// Publish it as at a turn's end: review, hold or push.
    Publish(PublishKind),
    /// A line the developer allowed whose commit the quit cut off: make its
    /// worktree and commit again (a failure says why, once, and closes it).
    Apply(String),
}

/// What `ledger` owes, at a start at `started_ms`. A fix is owed when its
/// card is live, raum publishes it (it has a destination and a worktree)
/// and it was neither handed over nor turned down, and its session is not
/// `busy` (working, or waiting on the developer mid-task: its turn's end
/// will come). A line is owed when it was allowed and committed but not
/// pushed; one allowed before this start without a commit is applied again.
pub(super) fn owed(ledger: &Ledger, started_ms: u64, busy: impl Fn(&str) -> bool) -> Vec<Owed> {
    let fixes = ledger.items.iter().filter(|i| {
        i.status.is_live()
            && i.fix_destination.is_some()
            && i.fix_worktree.is_some()
            && !i.fix_handed_over
            && !i.fix_declined
            && i.fix_session.as_deref().is_none_or(|s| !busy(s))
    });
    let mut out: Vec<Owed> = fixes
        .map(|i| Owed::Publish(PublishKind::Fix(i.id.clone())))
        .collect();
    for c in &ledger.conventions {
        // A line for the developer's own files has no commit to publish.
        if c.handed_over || c.pushed.is_some() || c.developer.is_some() {
            continue;
        }
        let live = matches!(c.state, ConventionState::Accepted | ConventionState::Opened);
        if live && c.destination.is_some() && c.worktree.is_some() {
            out.push(Owed::Publish(PublishKind::Convention(c.id.clone())));
        } else if c.state == ConventionState::Accepted
            && c.branch.is_none()
            && c.answered_at_ms < started_ms
        {
            out.push(Owed::Apply(c.id.clone()));
        }
    }
    out
}

/// After a start, once the agent sessions' states are known again (the
/// first beat): publish what [`owed`] lists in every active project. A
/// review the quit cut off is asked for again, a push that reached the
/// remote is finished with its pull request (the publisher's checks are
/// idempotent), and a fix whose session finished while raum was closed goes
/// to review.
pub(super) async fn resume_publishing<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    started_ms: u64,
) {
    use raum_core::agent::AgentState;
    let Some(state) = app.try_state::<crate::state::AppHandleState>() else {
        return;
    };
    let sessions = state
        .config_store
        .lock()
        .ok()
        .and_then(|store| store.read_sessions().ok())
        .map(|s| s.sessions)
        .unwrap_or_default();
    let busy = |id: &str| {
        let live = state
            .agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state_for(id);
        let last = sessions
            .iter()
            .find(|s| s.session_id == id)
            .and_then(|s| s.last_state);
        matches!(
            live.or(last),
            Some(AgentState::Working | AgentState::Waiting)
        )
    };
    let projects: Vec<String> = svc
        .active_projects(app)
        .into_iter()
        .map(|(slug, _, _)| slug)
        .collect();
    let mut work = Vec::new();
    for slug in projects {
        for o in owed(&svc.ledger(&slug), started_ms, busy) {
            work.push((slug.clone(), o));
        }
    }
    for (slug, o) in work {
        info!(project = %slug, ?o, "doppel: owed after the start");
        match o {
            Owed::Publish(kind) => super::publish::publish_and_tell(app, svc, &slug, kind).await,
            Owed::Apply(id) => super::convention::apply(app, svc, &slug, &id).await,
        }
    }
}

#[cfg(test)]
mod tests;
