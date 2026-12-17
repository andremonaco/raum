//! When doppel ran and when it did not (`raum_core::doppel::runtime`). The
//! heartbeat marks doppel alive every tick, and so does quitting raum, which
//! also stops every process doppel started
//! ([`super::process::kill_all_groups`]); the next start turns the span
//! since the mark into one stored gap, reconciles the attempts that were
//! active when raum stopped ([`recover_attempts`]), starts again — once —
//! an investigation the developer asked for that the quit cut off
//! ([`catch_up`]), and the first beat after it publishes what the quit left
//! owed on fixes ([`owed`]).

use std::collections::HashMap;
use std::path::PathBuf;

use raum_core::doppel::duty::evolve::{self, STEP_EXPLORING};
use raum_core::doppel::runtime::{KEY_ALIVE, RuntimeGap, closed_gap};
use raum_core::doppel::store::delegation::{
    Attempt, AttemptAction, AttemptState, RecoveryStep, Repository, recovery_step,
};
use raum_core::doppel::{DoppelStore, DutyFilter, DutyKind, Ledger, ThreadRole};
use tauri::{AppHandle, Manager, Runtime};
use tracing::{debug, info, warn};

use super::delegation::{SessionSeen, may_rerun_cut_off, observe, repository_of, session_seen};
use super::publish::PublishKind;
use super::service::{DoppelService, Research, emit_changed, skip_text};

/// doppel starts: store the gap since it was last alive, if there is one
/// worth telling. From here on doppel is alive.
pub(super) fn begin(store: &DoppelStore, now: u64) {
    if let Some((from_ms, to_ms)) = closed_gap(store.runtime_ms(KEY_ALIVE), now) {
        let gap = RuntimeGap {
            id: 0,
            from_ms,
            to_ms,
        };
        match store.record_gap(&gap) {
            Ok(_) => info!(from_ms, to_ms, "doppel: was not running"),
            Err(e) => warn!(error = %e, "doppel: recording when it was not running failed"),
        }
    }
    mark_alive(store, now);
}

/// A heartbeat tick, or the quit: doppel is (or was until now) running.
pub(super) fn mark_alive(store: &DoppelStore, now: u64) {
    if let Err(e) = store.runtime_set(&[(KEY_ALIVE, Some(&now.to_string()))]) {
        warn!(error = %e, "doppel: marking it alive failed");
    }
}

/// The investigations `ledger` still marks as running at a start: the quit
/// (or a crash) cut them off. Clears every mark, and returns, as `(id,
/// title)`, the ones to start again: the developer asked for them, and the
/// card is open with no report yet. One doppel started on its own is not
/// started again.
pub(super) fn cut_off_research(ledger: &mut Ledger) -> Vec<(String, String)> {
    let mut rerun = Vec::new();
    for item in ledger.items.iter_mut().filter(|i| i.research_running) {
        item.research_running = false;
        if item.research_requested && item.research.is_none() && item.status.is_live() {
            rerun.push((item.id.clone(), item.title.clone()));
        }
    }
    rerun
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

/// One attempt [`recover_in`] settled at a start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Recovered {
    /// Where it stood when raum stopped.
    pub(super) before: AttemptState,
    /// As it stands now.
    pub(super) after: Attempt,
}

/// Reconcile every attempt still active from before this start
/// (`started_ms`) by what can be seen now ([`observe`], by exact identity
/// only): one never launched is cancelled; a result that is there is
/// adopted, with its cost, once; a run inside raum that left none failed
/// (raum stopped it); work someone else has now is left to them and held
/// for the owner; work outside raum that shows nothing stays uncertain until
/// something shows it or the owner decides. Nothing is started again here.
///
/// `repository`: a project's repository now, `None` for one raum does not
/// know (its attempts stay as they are, for the next start that knows it);
/// a project that points at another repository now inherits nothing.
/// Attempts this start made itself are left alone.
pub(super) fn recover_in(
    store: &DoppelStore,
    started_ms: u64,
    repository: impl Fn(&str) -> Option<Repository>,
    ledger: impl Fn(&str) -> Ledger,
    session: impl Fn(&str) -> SessionSeen,
) -> Vec<Recovered> {
    let mut projects: HashMap<String, Option<(Repository, Ledger)>> = HashMap::new();
    let mut recovered = Vec::new();
    for attempt in store.active_attempts_all() {
        if attempt.created_at_ms >= started_ms || attempt.action == AttemptAction::Other {
            continue;
        }
        let known = projects.entry(attempt.project.clone()).or_insert_with(|| {
            repository(&attempt.project).map(|here| (here, ledger(&attempt.project)))
        });
        let Some((here, book)) = known.as_ref() else {
            continue;
        };
        let observation = observe(book, &attempt, &session);
        let step = recovery_step(&attempt, Some(here), &observation);
        if step == RecoveryStep::Keep {
            continue;
        }
        match store.recover_attempt(&attempt.project, &attempt, &step, started_ms) {
            Ok(Some(after)) => {
                info!(
                    project = %attempt.project,
                    subject = %attempt.subject,
                    action = attempt.action.as_str(),
                    state = after.state.as_str(),
                    "doppel: an attempt reconciled after the start"
                );
                recovered.push(Recovered {
                    before: attempt.state,
                    after,
                });
            }
            Ok(None) => {}
            Err(e) => {
                warn!(project = %attempt.project, error = %e, "doppel: reconciling an attempt failed");
            }
        }
    }
    recovered
}

/// [`recover_in`] for the active `projects`, with what the app knows: each
/// one's repository (read only where an attempt is left), its ledger, and
/// its agent sessions.
pub(super) fn recover_attempts<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    projects: &[String],
    started_ms: u64,
) -> Vec<Recovered> {
    let Some(state) = app.try_state::<crate::state::AppHandleState>() else {
        return Vec::new();
    };
    let roots: HashMap<String, PathBuf> = match state.config_store.lock() {
        Ok(store) => projects
            .iter()
            .filter_map(|slug| {
                let project = store.effective_project(slug).ok().flatten()?;
                Some((slug.clone(), project.root_path))
            })
            .collect(),
        Err(_) => return Vec::new(),
    };
    recover_in(
        svc.store(),
        started_ms,
        |slug| roots.get(slug).map(|root| repository_of(root)),
        |slug| svc.ledger(slug),
        |id| session_seen(&state, id),
    )
}

/// Tell the owner what the restart left unknown: work outside raum that
/// launched and shows no result yet. Nothing starts it again meanwhile.
/// Returns the projects told.
fn tell_uncertain(svc: &DoppelService, recovered: &[Recovered]) -> Vec<String> {
    let mut told: Vec<String> = Vec::new();
    for attempt in recovered
        .iter()
        .map(|r| &r.after)
        .filter(|a| a.state == AttemptState::Uncertain)
    {
        let what = match attempt.action {
            AttemptAction::Fix => "the fix session I started",
            AttemptAction::Push => "the push of my fix",
            AttemptAction::Merge => "the merge of my fix",
            _ => continue,
        };
        svc.post(
            &attempt.project,
            ThreadRole::Event,
            &format!(
                "After the restart I cannot tell whether {what} went through. \
                 I start nothing again until something shows it, or you decide."
            ),
            attempt.subject.strip_prefix("card:"),
        );
        if !told.contains(&attempt.project) {
            told.push(attempt.project.clone());
        }
    }
    told
}

/// After a start, before the first tick: the attempts active when raum
/// stopped are reconciled ([`recover_attempts`]); then in every active
/// project an investigation the developer asked for that the quit cut off
/// is started again, once — cut off again, it waits for their click
/// ([`may_rerun_cut_off`]) — and an exploration cut off goes back for a
/// click. What came due meanwhile needs nothing here: duties, routines and
/// the focus are kept by date, and the first beat takes them up.
pub(super) fn catch_up<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    projects: &[String],
    now: u64,
) {
    let recovered = recover_attempts(svc, app, projects, now);
    let told = tell_uncertain(svc, &recovered);
    for slug in projects {
        super::workflow::recover_runs(svc, slug, now);
        let mut rerun = Vec::new();
        svc.mutate(slug, |ledger, _| {
            let marked = ledger.items.iter().any(|i| i.research_running);
            rerun = cut_off_research(ledger);
            marked
        });
        if release_explorations(svc, slug, now) > 0 || !rerun.is_empty() || told.contains(slug) {
            emit_changed(app, slug);
        }
        let (rerun, again): (Vec<_>, Vec<_>) = rerun
            .into_iter()
            .partition(|(item_id, _)| may_rerun_cut_off(svc.store(), slug, item_id));
        for (item_id, title) in again {
            svc.post(
                slug,
                ThreadRole::Event,
                &format!(
                    "The investigation of \"{title}\" was cut off again when raum quit; \
                     it waits for your click."
                ),
                Some(&item_id),
            );
        }
        for (item_id, title) in rerun {
            // Said at once: a run the developer asked for is not held back
            // by the budget, so it starts unless doppel is off or busy with
            // that card, which is said after it.
            svc.post(
                slug,
                ThreadRole::Event,
                &format!(
                    "The investigation of \"{title}\" was cut off when raum quit; \
                     I started it again."
                ),
                Some(&item_id),
            );
            let (svc, app, project) = (svc.clone(), app.clone(), slug.clone());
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

/// The fixes raum still has to publish after a start, as at a turn's end
/// (the push question). A fix's session keeps running in tmux and may have
/// finished while raum was closed: its turn's end was never seen. Nothing
/// else calls the publisher for those. A fix is owed when its card is live, raum publishes it (it
/// has a destination and a worktree) and it was neither handed over nor
/// turned down, and its session is not `busy` (working, or waiting on the
/// developer mid-task: its turn's end will come).
pub(super) fn owed(ledger: &Ledger, busy: impl Fn(&str) -> bool) -> Vec<PublishKind> {
    let fixes = ledger.items.iter().filter(|i| {
        i.status.is_live()
            && i.fix_destination.is_some()
            && i.fix_worktree.is_some()
            && !i.fix_handed_over
            && !i.fix_declined
            && i.fix_session.as_deref().is_none_or(|s| !busy(s))
    });
    fixes.map(|i| PublishKind::Fix(i.id.clone())).collect()
}

/// After a start, once the agent sessions' states are known again (the
/// first beat): publish what [`owed`] lists in every active project. A fix
/// whose session finished while raum was closed gets its push question (the
/// publisher's checks are idempotent: a question already asked is not asked
/// again).
pub(super) async fn resume_publishing<R: Runtime>(svc: &DoppelService, app: &AppHandle<R>) {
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
        for kind in owed(&svc.ledger(&slug), busy) {
            work.push((slug.clone(), kind));
        }
    }
    for (slug, kind) in work {
        info!(project = %slug, ?kind, "doppel: owed after the start");
        super::publish::publish_and_tell(app, svc, &slug, kind).await;
    }
}

#[cfg(test)]
mod recovery_tests;
#[cfg(test)]
mod tests;
