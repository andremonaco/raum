//! When doppel ran and when it did not (`raum_core::doppel::runtime`). The
//! heartbeat marks doppel alive every tick, and so does quitting raum, which
//! also stops every process doppel started
//! ([`super::process::kill_all_groups`]); the next start turns the span
//! since the mark into one stored gap, starts again an investigation the
//! developer asked for that the quit cut off ([`catch_up`]), and the first
//! beat after it publishes what the quit left owed on fixes ([`owed`]).

use raum_core::doppel::duty::evolve::{self, STEP_EXPLORING};
use raum_core::doppel::runtime::{KEY_ALIVE, RuntimeGap, closed_gap};
use raum_core::doppel::{DoppelStore, DutyFilter, DutyKind, Ledger, ThreadRole};
use tauri::{AppHandle, Manager, Runtime};
use tracing::{debug, info, warn};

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

/// After a start, before the first tick, in every active project: an
/// investigation the developer asked for that the quit cut off is started
/// again, once, and an exploration cut off goes back for a click. What
/// came due meanwhile needs nothing here: duties, routines and the focus
/// are kept by date, and the first beat takes them up.
pub(super) fn catch_up<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    projects: &[String],
    now: u64,
) {
    for slug in projects {
        let mut rerun = Vec::new();
        svc.mutate(slug, |ledger, _| {
            let marked = ledger.items.iter().any(|i| i.research_running);
            rerun = cut_off_research(ledger);
            marked
        });
        if release_explorations(svc, slug, now) > 0 || !rerun.is_empty() {
            emit_changed(app, slug);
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
/// (review, hold or push). Quitting kills a review in flight (the gate
/// loads it as interrupted, and only the publisher asks for a new one), a
/// push may have reached the remote with no pull request after it, and a
/// fix's session keeps running in tmux and may have finished while raum was
/// closed: its turn's end was never seen. Nothing else calls the publisher
/// for those. A fix is owed when its card is live, raum publishes it (it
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
/// first beat): publish what [`owed`] lists in every active project. A
/// review the quit cut off is asked for again, a push that reached the
/// remote is finished with its pull request (the publisher's checks are
/// idempotent), and a fix whose session finished while raum was closed goes
/// to review.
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
mod tests;
