//! The one picker for the whole app (plan 30 §3.9): after each heartbeat,
//! rank what is worth doing in every project (`select::rank_work`: due
//! work, commitments at risk, someone waiting, the focus, upkeep), order it
//! across projects (`select::pick_order`: the project that waited longest
//! first) and start **at most one** thing that nothing new asked for.
//!
//! A look goes through its gates here: the cap on looks started this way
//! (`select::elective_cap`), the pace, the project's look gap and share of
//! the budget, no session working there, and no other such look in flight
//! anywhere. A duty's model step comes back with its duty id untouched;
//! plan 60's P6.0 adds its gate and its start in [`start`].

use std::collections::HashMap;

use raum_core::config::DoppelConfig;
use raum_core::doppel::select::{
    self, LookCheck, ProjectRanking, SelectInput, elective_cap, look_allowed, pick_order,
};
use raum_core::doppel::situation::Action;
use raum_core::doppel::{Ledger, Pace, Rung, Selection, budget_share};
use tauri::{AppHandle, Manager, Runtime};
use tracing::{debug, info};

use super::service::{
    self, DoppelService, Trigger, is_look, observer_harness, project_session_working, runs_today,
};
use super::watch;
use crate::state::AppHandleState;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// Rank every enabled, unpaused project's work and start at most one entry
/// of it. Called after each beat; returns once it started (or did not
/// start) something, not when that finished.
pub(super) async fn pick_and_start<R: Runtime>(svc: &DoppelService, app: &AppHandle<R>) {
    // At most one look started this way is in flight across the app.
    if svc.elective_in_flight() {
        return;
    }
    let (s, handle) = (svc.clone(), app.clone());
    let picked = tauri::async_runtime::spawn_blocking(move || pick(&s, &handle))
        .await
        .ok()
        .flatten();
    if let Some((slug, selection)) = picked {
        start(svc, app, slug, selection);
    }
}

/// Start what [`pick`] chose.
fn start<R: Runtime>(svc: &DoppelService, app: &AppHandle<R>, slug: String, selection: Selection) {
    match &selection.action {
        Action::Look => {
            let (rung, subject) = (selection.rung, selection.subject.clone());
            if !svc.begin_elective(&slug, selection) {
                return;
            }
            info!(project = %slug, ?rung, %subject, "doppel: picked a look");
            let guard = ElectiveGuard {
                svc: svc.clone(),
                slug: slug.clone(),
            };
            let (s, handle) = (svc.clone(), app.clone());
            tauri::async_runtime::spawn(async move {
                if let Err(skip) = s.run(&handle, &slug, Trigger::Elective).await {
                    debug!(project = %slug, ?skip, "doppel: picked look skipped");
                }
                drop(guard);
            });
        }
        // Plan 60's P6.0: load this duty by its id, run its step gate and
        // start its step. Until then a duty never passes the walk's gate.
        Action::DutyStep { duty_id } => {
            debug!(project = %slug, duty = %duty_id, "doppel: duty steps start with plan 60");
        }
    }
}

/// Ends the picker's look however its task ends, a panic included, so the
/// app never stays stuck with one "in flight".
struct ElectiveGuard {
    svc: DoppelService,
    slug: String,
}

impl Drop for ElectiveGuard {
    fn drop(&mut self) {
        self.svc.end_elective(&self.slug);
    }
}

/// What the gates know about one project, read once per pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProjectGate {
    /// When its last look ran, and how long its cadence waits between two.
    last_look_ms: u64,
    look_gap_ms: u64,
    /// The plan is nearly used, or the day's budget spent.
    backing_off: bool,
    budget_spent: bool,
    pace: Pace,
    /// Its looks in the last 24 hours, and its share of the daily runs.
    looks_today: usize,
    share: u32,
    /// Looks the picker started in the last 24 hours across all projects,
    /// and how many it may (`select::elective_cap`).
    elective_24h: u32,
    cap: u32,
    /// An agent session of the project is working, or doppel holds it.
    session_working: bool,
    running: bool,
}

/// Whether a look picked for `selection` may start in a project now.
fn look_gate(gate: &ProjectGate, selection: &Selection, now_ms: u64) -> bool {
    look_allowed(&LookCheck {
        rung: selection.rung,
        guess: selection.guess,
        looks_24h: gate.elective_24h,
        cap: gate.cap,
        pace: gate.pace,
    }) && now_ms.saturating_sub(gate.last_look_ms) >= gate.look_gap_ms
        && !gate.backing_off
        && !gate.budget_spent
        && gate.looks_today < gate.share as usize
        && !gate.session_working
        && !gate.running
}

/// The first entry of `order` its gate lets start: at most one. A look
/// asks `look_ok(slug, selection)`, a duty step `step_ok(slug, duty_id,
/// selection)`; the duty id comes back as it went in.
fn walk(
    order: Vec<(String, Selection)>,
    mut look_ok: impl FnMut(&str, &Selection) -> bool,
    mut step_ok: impl FnMut(&str, &str, &Selection) -> bool,
) -> Option<(String, Selection)> {
    order
        .into_iter()
        .find(|(slug, selection)| match &selection.action {
            Action::Look => look_ok(slug, selection),
            Action::DutyStep { duty_id } => step_ok(slug, duty_id, selection),
        })
}

/// One project's ranking (`select::rank_work`): signals from its built-in
/// watches (none from a muted one), its situation, and its duties. Also
/// what the project's settings show as next (`super::picture`).
pub(super) fn rank(
    ledger: &Ledger,
    cfg: &DoppelConfig,
    live_duties: &[String],
    now_ms: u64,
    offset_min: i32,
) -> Vec<Selection> {
    let muted = |w: &str| ledger.is_muted(w) || cfg.is_muted(w);
    // What an open duty follows is plan 60's `work::covers`; none yet.
    let signals = select::signals_from_ledger(ledger, muted, |_| false);
    select::rank_work(&SelectInput {
        now_ms,
        utc_offset_minutes: offset_min,
        // Duty candidates come from plan 60's `work::candidates` (P6.0).
        duties: &[],
        live_duty_subjects: live_duties,
        situation: &ledger.situation,
        signals: &signals,
        owner_focus_gap_ms: ledger.tempo(now_ms).elective_gap_ms(),
    })
}

/// doppel understands a project first (plan 25 §3.13): until its overview
/// was shown (`Understanding::ready`) only due work stays, so no elective
/// look and no duty step starts there.
pub(super) fn understood_only(ranked: Vec<Selection>, ready: bool) -> Vec<Selection> {
    if ready {
        return ranked;
    }
    ranked.into_iter().filter(|s| s.rung == Rung::Due).collect()
}

/// Rank every project and choose the one entry to start, if any.
fn pick<R: Runtime>(svc: &DoppelService, app: &AppHandle<R>) -> Option<(String, Selection)> {
    let projects = svc.active_projects(app);
    if projects.is_empty() {
        return None;
    }
    let state: tauri::State<'_, AppHandleState> = app.state();
    let now = service::now_ms();
    let ledgers: Vec<(String, DoppelConfig, Ledger)> = projects
        .into_iter()
        .map(|(slug, _, cfg)| {
            let ledger = svc.ledger(&slug);
            (slug, cfg, ledger)
        })
        .filter(|(_, _, ledger)| !ledger.paused)
        .collect();
    let offset_min = watch::local_utc_offset() / 60;
    let ranked: Vec<Vec<Selection>> = ledgers
        .iter()
        .map(|(slug, cfg, ledger)| {
            understood_only(
                rank(ledger, cfg, &svc.live_duty_subjects(slug), now, offset_min),
                ledger.understanding.ready(),
            )
        })
        .collect();
    if ranked.iter().all(Vec::is_empty) {
        return None;
    }
    let order = pick_order(
        &ledgers
            .iter()
            .zip(&ranked)
            .map(|((slug, _, ledger), ranked)| ProjectRanking {
                slug,
                ranked,
                last_elective_ms: ledger.situation.last_elective_ms,
            })
            .collect::<Vec<_>>(),
    );

    let since = now.saturating_sub(DAY_MS);
    let elective_24h = ledgers
        .iter()
        .flat_map(|(_, _, ledger)| &ledger.runs)
        .filter(|r| r.elective && r.at_ms >= since)
        .count();
    let elective_24h = u32::try_from(elective_24h).unwrap_or(u32::MAX);
    let sessions = state
        .config_store
        .lock()
        .ok()
        .and_then(|store| store.read_sessions().ok())
        .map(|s| s.sessions)
        .unwrap_or_default();
    let weights = svc.weights(&state, now);
    // Read once per project, and only for projects the walk reaches.
    let mut gates: HashMap<String, ProjectGate> = HashMap::new();
    let mut gate_of = |slug: &str| -> Option<ProjectGate> {
        if let Some(gate) = gates.get(slug) {
            return Some(*gate);
        }
        let (_, cfg, ledger) = ledgers.iter().find(|(s, _, _)| s == slug)?;
        let observer = observer_harness(app, slug, cfg);
        let working = {
            let agents = state
                .agents
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            project_session_working(&sessions, slug, |id| agents.state_for(id))
        };
        let gate = ProjectGate {
            last_look_ms: ledger
                .runs
                .iter()
                .rev()
                .find(|r| is_look(r))
                .map_or(0, |r| r.at_ms),
            look_gap_ms: ledger.tempo(now).look_gap_ms(),
            backing_off: svc.backing_off(cfg, observer),
            budget_spent: svc.budget_spent(&state, cfg),
            pace: svc.pace(&state, cfg, observer),
            looks_today: runs_today(ledger, false),
            share: budget_share(cfg.daily_run_cap, ledger.budget_weight(now), &weights, 3),
            elective_24h,
            cap: elective_cap(cfg.daily_run_cap),
            session_working: working,
            running: svc.is_running(slug),
        };
        gates.insert(slug.to_string(), gate);
        Some(gate)
    };
    walk(
        order,
        |slug, selection| gate_of(slug).is_some_and(|g| look_gate(&g, selection, now)),
        // Plan 60's P6.0 puts its `step_gate` here.
        |_, _, _| false,
    )
}

#[cfg(test)]
mod tests {
    use raum_core::doppel::Situation;
    use raum_core::doppel::WorkKind;
    use raum_core::doppel::select::{Candidate, Signal, SignalKind, rank_work};

    use super::*;

    const NOW: u64 = 1_796_385_600_000; // 4 Dec 2026, 12:00 UTC
    const HOUR_MS: u64 = 60 * 60 * 1000;

    fn look(subject: &str, rung: Rung) -> Selection {
        Selection {
            rung,
            kind: WorkKind::Respond,
            action: Action::Look,
            subject: subject.into(),
            reason: format!("{subject} waits"),
            because: format!("{subject} waits"),
            evidence_at_ms: NOW - DAY_MS,
            guess: false,
        }
    }

    fn open_gate() -> ProjectGate {
        ProjectGate {
            last_look_ms: NOW - 2 * DAY_MS,
            look_gap_ms: 6 * HOUR_MS,
            backing_off: false,
            budget_spent: false,
            pace: Pace::Full,
            looks_today: 0,
            share: 10,
            elective_24h: 0,
            cap: 3,
            session_working: false,
            running: false,
        }
    }

    #[test]
    fn picker_starts_at_most_one() {
        let order = vec![
            ("alpha".to_string(), look("a", Rung::Demand)),
            ("beta".to_string(), look("b", Rung::Demand)),
            ("gamma".to_string(), look("c", Rung::Focus)),
        ];
        let mut asked = Vec::new();
        let chosen = walk(
            order.clone(),
            |slug, _| {
                asked.push(slug.to_string());
                true
            },
            |_, _, _| true,
        );
        assert_eq!(chosen, Some(order[0].clone()));
        // The walk stops at the first entry that may start.
        assert_eq!(asked, ["alpha"]);
        // Nothing may start: nothing does.
        assert_eq!(walk(order, |_, _| false, |_, _, _| false), None);
    }

    #[test]
    fn duty_candidate_comes_back_as_duty_step_with_its_id() {
        let situation = Situation::default();
        let duty = Candidate {
            duty_id: "d1".into(),
            rung: Rung::Demand,
            kind: WorkKind::Respond,
            reason: "issue #12 has waited for an answer since 2 Dec".into(),
            because: "issue #12 has waited for the developer's answer since 2 Dec".into(),
            due_ms: None,
            since_ms: NOW - 2 * DAY_MS,
        };
        let alpha = rank_work(&SelectInput {
            now_ms: NOW,
            utc_offset_minutes: 0,
            duties: std::slice::from_ref(&duty),
            live_duty_subjects: &[],
            situation: &situation,
            signals: &[],
            owner_focus_gap_ms: DAY_MS,
        });
        let review = Signal {
            key: "pull_requests:review:41".into(),
            kind: SignalKind::ReviewWaiting,
            since_ms: NOW - 2 * DAY_MS,
            dated_by_source: true,
            digest: "d41".into(),
            label: "#41".into(),
        };
        let beta = rank_work(&SelectInput {
            now_ms: NOW,
            utc_offset_minutes: 0,
            duties: &[],
            live_duty_subjects: &[],
            situation: &situation,
            signals: std::slice::from_ref(&review),
            owner_focus_gap_ms: DAY_MS,
        });
        let order = pick_order(&[
            ProjectRanking {
                slug: "beta",
                ranked: &beta,
                last_elective_ms: NOW,
            },
            ProjectRanking {
                slug: "alpha",
                ranked: &alpha,
                last_elective_ms: 0,
            },
        ]);
        let mut stepped = Vec::new();
        let chosen = walk(
            order.clone(),
            |_, _| true,
            |slug, id, _| {
                stepped.push((slug.to_string(), id.to_string()));
                true
            },
        )
        .unwrap();
        assert_eq!(chosen.0, "alpha", "the project that waited longest first");
        assert_eq!(
            chosen.1.action,
            Action::DutyStep {
                duty_id: "d1".into()
            }
        );
        assert_eq!(chosen.1.subject, "duty:d1");
        assert_eq!(stepped, [("alpha".to_string(), "d1".to_string())]);
        // While duty steps cannot start (until plan 60), the look behind it
        // is picked instead.
        let chosen = walk(order, |_, _| true, |_, _, _| false).unwrap();
        assert_eq!(chosen.0, "beta");
        assert_eq!(chosen.1.action, Action::Look);
    }

    #[test]
    fn picker_waits_for_the_overview() {
        let duty = |id: &str, rung: Rung| Candidate {
            duty_id: id.into(),
            rung,
            kind: WorkKind::Maintain,
            reason: format!("duty {id} is open"),
            because: format!("duty {id} is open"),
            due_ms: None,
            since_ms: NOW - 2 * DAY_MS,
        };
        let ranked = rank_work(&SelectInput {
            now_ms: NOW,
            utc_offset_minutes: 0,
            duties: &[duty("d1", Rung::Commitment), duty("due", Rung::Due)],
            live_duty_subjects: &[],
            situation: &Situation::default(),
            signals: &[Signal {
                key: "pull_requests:review:41".into(),
                kind: SignalKind::ReviewWaiting,
                since_ms: NOW - 2 * DAY_MS,
                dated_by_source: true,
                digest: "d41".into(),
                label: "#41".into(),
            }],
            owner_focus_gap_ms: DAY_MS,
        });
        assert!(
            ranked
                .iter()
                .any(|s| s.rung == Rung::Demand && s.action == Action::Look)
        );
        assert_eq!(ranked.len(), 3);

        // Before the overview: the demand look and the duty step are
        // dropped; the due one stays.
        let waiting = understood_only(ranked.clone(), false);
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].rung, Rung::Due);
        assert_eq!(
            waiting[0].action,
            Action::DutyStep {
                duty_id: "due".into()
            }
        );
        let order = pick_order(&[ProjectRanking {
            slug: "alpha",
            ranked: &waiting,
            last_elective_ms: 0,
        }]);
        let chosen = walk(order, |_, _| true, |_, _, _| true).unwrap();
        assert_eq!(chosen.1.subject, "duty:due");
        // Nothing due: nothing at all.
        assert!(understood_only(vec![look("a", Rung::Focus)], false).is_empty());

        // After it, everything ranked stays, in order.
        assert_eq!(understood_only(ranked.clone(), true), ranked);
    }

    #[test]
    fn picker_skips_project_in_look_gap_or_with_working_session() {
        let selection = look("a", Rung::Demand);
        assert!(look_gate(&open_gate(), &selection, NOW));
        let in_gap = ProjectGate {
            last_look_ms: NOW - HOUR_MS,
            ..open_gate()
        };
        assert!(!look_gate(&in_gap, &selection, NOW));
        let working = ProjectGate {
            session_working: true,
            ..open_gate()
        };
        assert!(!look_gate(&working, &selection, NOW));
        let running = ProjectGate {
            running: true,
            ..open_gate()
        };
        assert!(!look_gate(&running, &selection, NOW));
        // The other gates: the budget, the plan, the share, the cap.
        for closed in [
            ProjectGate {
                budget_spent: true,
                ..open_gate()
            },
            ProjectGate {
                backing_off: true,
                ..open_gate()
            },
            ProjectGate {
                looks_today: 10,
                ..open_gate()
            },
            ProjectGate {
                elective_24h: 3,
                ..open_gate()
            },
        ] {
            assert!(!look_gate(&closed, &selection, NOW), "{closed:?}");
        }
        // Due work ignores the cap, not the rest.
        let due = look("duty:d1", Rung::Due);
        let capped = ProjectGate {
            elective_24h: 3,
            ..open_gate()
        };
        assert!(look_gate(&capped, &due, NOW));

        // The walk passes over the project in its gap to the next one.
        let gates: HashMap<&str, ProjectGate> = [("alpha", in_gap), ("beta", open_gate())]
            .into_iter()
            .collect();
        let order = vec![
            ("alpha".to_string(), look("a", Rung::Demand)),
            ("beta".to_string(), look("b", Rung::Demand)),
        ];
        let chosen = walk(
            order,
            |slug, s| look_gate(&gates[slug], s, NOW),
            |_, _, _| false,
        );
        assert_eq!(chosen.map(|(slug, _)| slug).as_deref(), Some("beta"));
    }

    #[test]
    fn a_muted_watch_gives_the_picker_nothing() {
        use raum_core::doppel::model::FactState;
        let mut ledger = Ledger::default();
        ledger.facts.insert(
            "pull_requests:review:41".into(),
            FactState {
                digest: "d41".into(),
                first_seen_ms: NOW - DAY_MS,
                since_ms: NOW - 2 * DAY_MS,
                ..FactState::default()
            },
        );
        let cfg = DoppelConfig::default();
        let ranked = rank(&ledger, &cfg, &[], NOW, 0);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].rung, Rung::Demand);
        let muted = DoppelConfig {
            muted: vec!["pull_requests".into()],
            ..DoppelConfig::default()
        };
        assert!(rank(&ledger, &muted, &[], NOW, 0).is_empty());
    }
}
