//! What doppel follows, after each heartbeat (`raum_core::doppel::duty`):
//! the beat's watch report and the probes that ran become one answer per
//! subject, standing failures are kept current, the live duties due now
//! are stepped with what `git` and `gh` show, the work kinds' syncs run,
//! and what the developer must hear is posted. Free: no model and no
//! budget check. The work kinds' paid step is [`work`]'s, started by the
//! picker.

mod ci;
pub(super) mod decision;
#[cfg(test)]
mod decision_tests;
mod evolve;
mod fix;
#[cfg(test)]
mod fix_tests;
mod maintain;
pub(super) mod operate;
#[cfg(test)]
mod operate_tests;
mod respond;
#[cfg(test)]
mod tests;
mod tidy;
pub(super) mod work;
#[cfg(test)]
mod work_tests;

use std::collections::BTreeMap;
use std::path::Path;

use raum_core::config::{Autonomy, DoppelConfig, TrackedSession};
use raum_core::doppel::duty::condition::sync_conditions;
use raum_core::doppel::duty::engine::{self, Seen, WatchAnswer};
use raum_core::doppel::duty::{Tell, budget_frees_at};
use raum_core::doppel::{
    DutyFilter, Ledger, ThreadMessage, ThreadRole, WATCH_DEPENDABOT_PRS, WATCH_ISSUES, WATCH_LOGS,
    WATCH_OPERATIONS, WATCH_SECURITY_ALERTS, WATCH_TIDY,
};
use raum_core::store::StoreError;
use tauri::{AppHandle, Manager, Runtime};
use tracing::warn;

use super::service::{
    DoppelService, now_ms, observer_harness, project_session_working, spends_since, watch_skipped,
};
use super::watch::WatchReport;
use crate::state::AppHandleState;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// Bring the project's duties up to this beat: answers → conditions →
/// reads → step → tells, then the explorations and the tidy pass. Called
/// once per heartbeat after the probes ran.
/// `probes`: each probe that ran this beat and its exit code.
pub(super) async fn after_beat<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: &str,
    root: &Path,
    cfg: &DoppelConfig,
    report: &WatchReport,
    probes: &[(String, Option<i32>)],
) {
    let now = now_ms();
    follow(svc, slug, root, cfg, report, probes, now).await;
    // Explorations wait for a day with plenty of the budget left.
    let pace = svc.pace(
        &app.state::<AppHandleState>(),
        cfg,
        observer_harness(app, slug, cfg),
    );
    evolve::sync(svc, slug, cfg, pace, now);
    // tidy collects only while no session of the project is working.
    let (sessions, working) = {
        let state = app.state::<AppHandleState>();
        let sessions: Vec<TrackedSession> = state
            .config_store
            .lock()
            .ok()
            .and_then(|store| store.read_sessions().ok())
            .map(|s| s.sessions)
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.project_slug.as_deref() == Some(slug))
            .collect();
        let agents = state
            .agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let working = project_session_working(&sessions, slug, |id| agents.state_for(id));
        (sessions, working)
    };
    let muted = switched_off(&svc.ledger(slug), cfg, WATCH_TIDY);
    tidy::sync(svc, slug, root, muted, &sessions, working, now);
}

/// [`after_beat`] at `now`, without the app handle.
async fn follow(
    svc: &DoppelService,
    slug: &str,
    root: &Path,
    cfg: &DoppelConfig,
    report: &WatchReport,
    probes: &[(String, Option<i32>)],
    now: u64,
) {
    let ledger = svc.ledger(slug);
    let store = svc.store();
    let answers = answers(report);
    let muted = |w: &str| switched_off(&ledger, cfg, w);
    let first = || -> Result<Seen, StoreError> {
        let live = store.duties(slug, DutyFilter::Live);
        let outcomes = engine::outcomes(&answers, probes, &engine::wanted(&live), now);
        sync_conditions(store, slug, &ledger, &outcomes, &muted, now)?;
        Ok(Seen {
            now_ms: now,
            outcomes,
            replied: decision::replied(store, slug),
            due_for: due_for(store, slug, &ledger, now),
            ..Seen::default()
        })
    };
    let mut seen = match first() {
        Ok(seen) => seen,
        Err(e) => {
            warn!(error = %e, project = slug, "doppel: duties not brought up to date");
            return;
        }
    };
    let reads = engine::reads(store, slug, &ledger, &seen.outcomes, now);
    if !reads.is_empty() {
        ci::gather(root, &reads, &mut seen).await;
        fix::gather(root, &reads, &mut seen).await;
    }
    let pairs = engine::pairs_to_check(store, slug, &seen);
    if !pairs.is_empty() {
        ci::gather_pairs(root, &pairs, &mut seen).await;
    }
    let mut tells = match engine::advance(store, slug, &ledger, &seen) {
        Ok(tells) => tells,
        Err(e) => {
            warn!(error = %e, project = slug, "doppel: duties not stepped");
            Vec::new()
        }
    };
    // The work kinds' own syncs (plan 60): code only, at any pace.
    tells.extend(respond::sync(svc, slug, root, muted(WATCH_ISSUES), report, now).await);
    tells.extend(
        maintain::sync(
            svc,
            slug,
            root,
            muted(WATCH_DEPENDABOT_PRS),
            muted(WATCH_SECURITY_ALERTS),
            report,
            now,
        )
        .await,
    );
    let logs_stopped = if muted(WATCH_LOGS) {
        Some(operate::MUTED)
    } else if cfg.observe == Autonomy::Off {
        Some(operate::OBSERVE_OFF)
    } else {
        None
    };
    tells.extend(operate::sync(svc, slug, root, logs_stopped, &operate::Cli, now).await);
    decision::settle_from_items(store, slug, &ledger);
    for tell in &tells {
        svc.post_tell(slug, tell);
    }
}

/// The beat's report as one answer per watch: `complete` when it ran and
/// returned everything it covers, the keys it could judge when it saw only
/// part, and every key it reported (a blind watch's included: what it did
/// report is still failing).
fn answers(report: &WatchReport) -> Vec<WatchAnswer> {
    fn answer<'a>(
        by_watch: &'a mut BTreeMap<String, WatchAnswer>,
        watch: &str,
    ) -> &'a mut WatchAnswer {
        by_watch
            .entry(watch.to_string())
            .or_insert_with(|| WatchAnswer {
                watch: watch.to_string(),
                ..WatchAnswer::default()
            })
    }
    let mut by_watch = BTreeMap::new();
    for watch in &report.collected {
        answer(&mut by_watch, watch).complete = !report.capped.contains(watch);
    }
    for (watch, keys) in &report.judged {
        answer(&mut by_watch, watch)
            .judged
            .extend(keys.iter().cloned());
    }
    for fact in &report.facts {
        answer(&mut by_watch, &fact.watch)
            .failing
            .push(fact.key.clone());
    }
    by_watch.into_values().collect()
}

/// Whether the developer switched the check behind a watch off: its mute
/// (as for polling, [`watch_skipped`]), or `observe = off` for the health
/// checks. A mute doppel learned does not count: that watch is still read.
fn switched_off(ledger: &Ledger, cfg: &DoppelConfig, watch: &str) -> bool {
    watch_skipped(ledger, cfg, false, watch)
        || (watch == WATCH_OPERATIONS && cfg.observe == Autonomy::Off)
}

/// The repository's default branch on GitHub, as the CI watch asks it. The
/// tidy pass reads the local one instead (`tidy::default_branch`): it works
/// on local branches, also without GitHub.
async fn default_branch(root: &Path) -> Option<String> {
    let out = crate::commands::github::gh::run(
        root,
        &[
            "repo",
            "view",
            "--json",
            "defaultBranchRef",
            "-q",
            ".defaultBranchRef.name",
        ],
    )
    .await
    .ok()?;
    let branch = out.stdout.trim();
    (out.ok && !branch.is_empty()).then(|| branch.to_string())
}

/// The date a promise in the situation gives each live duty without one.
fn due_for(
    store: &raum_core::doppel::DoppelStore,
    slug: &str,
    ledger: &Ledger,
    now: u64,
) -> BTreeMap<String, u64> {
    store
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .filter(|d| d.due_ms.is_none())
        .filter_map(|d| {
            Some((
                d.subject.clone(),
                ledger.situation.due_for(&d.subject, now)?,
            ))
        })
        .collect()
}

impl DoppelService {
    /// Post what a duty owes the developer, bound to that duty. An urgent
    /// one stays pinned until they answer it.
    pub(super) fn post_tell(&self, slug: &str, tell: &Tell) {
        let text = tell.text.trim();
        if text.is_empty() {
            return;
        }
        let message = ThreadMessage {
            at_ms: now_ms(),
            role: ThreadRole::Doppel,
            text: text.to_string(),
            item_id: tell.item_id.clone(),
            duty_id: Some(tell.duty_id.clone()),
            urgent: tell.urgent,
            ..ThreadMessage::default()
        };
        if let Err(e) = self.append(slug, message) {
            warn!(error = %e, project = slug, "doppel: thread append failed");
        }
    }

    /// When the day's dollar budget has room again: the oldest spends of
    /// the last 24 hours, across projects, age out. `None` when it is not
    /// spent, or the budget is a share of the plan (or there is none).
    pub(super) fn budget_frees_at(
        &self,
        state: &AppHandleState,
        cfg: &DoppelConfig,
    ) -> Option<u64> {
        if cfg.daily_budget_cents == 0 {
            return None;
        }
        let now = now_ms();
        let slugs = state
            .config_store
            .lock()
            .ok()
            .and_then(|s| s.list_project_slugs().ok())
            .unwrap_or_default();
        let spends: Vec<(u64, u64)> = slugs
            .iter()
            .flat_map(|slug| spends_since(&self.ledger(slug), now.saturating_sub(DAY_MS)))
            .collect();
        budget_frees_at(&spends, u64::from(cfg.daily_budget_cents) * 10_000, now)
    }
}
