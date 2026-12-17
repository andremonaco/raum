use raum_core::doppel::situation::Action as Pick;
use raum_core::doppel::store::delegation::{
    DecisionMode, RETRY_AFTER_FAILURE_MS, ReceiptEffect, SourceState,
};
use raum_core::doppel::{RunRecord, Rung, WorkKind};
use raum_core::store::ConfigStore;

use super::*;

const SLUG: &str = "app";
const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;

/// One project with doppel on, a doppel store, the app's state without an
/// app.
struct Fx {
    _dir: tempfile::TempDir,
    svc: DoppelService,
    state: AppHandleState,
}

impl Fx {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigStore::new(dir.path().join("config"));
        config.ensure_layout().unwrap();
        let root = dir.path().join(SLUG);
        std::fs::create_dir_all(&root).unwrap();
        let mut project = raum_core::project::project_with_defaults(SLUG, root);
        project.slug = SLUG.to_string();
        config.write_project(&project).unwrap();
        let mut cfg = config.read_config().unwrap();
        cfg.doppel.enabled = true;
        config.write_config(&cfg).unwrap();
        Self {
            svc: DoppelService::with_root(&dir.path().join("doppel")),
            state: AppHandleState {
                config_store: std::sync::Mutex::new(config),
                ..AppHandleState::default()
            },
            _dir: dir,
        }
    }

    fn claim(&self, selection: &Selection, run: &str, now: u64) -> Result<Claim, RunSkip> {
        claim_look(&self.svc, &self.state, SLUG, selection, run, now)
    }

    fn looks(&self, subject: &str) -> Vec<Attempt> {
        self.svc
            .store()
            .attempts_of(SLUG, subject, AttemptAction::Look)
    }

    fn effects(&self, attempt: i64) -> Vec<ReceiptEffect> {
        self.svc
            .store()
            .attempt_receipts(SLUG, attempt)
            .iter()
            .map(|r| r.effect)
            .collect()
    }

    fn picked(&self, subject: &str) -> bool {
        self.svc.ledger(SLUG).situation.picked.contains_key(subject)
    }

    /// A dollar a day, and two of them spent two hours ago; `false`: no
    /// budget.
    fn budget_spent(&self, spent: bool) {
        {
            let store = self.state.config_store.lock().unwrap();
            let mut cfg = store.read_config().unwrap();
            cfg.doppel.daily_budget_cents = if spent { 100 } else { 0 };
            store.write_config(&cfg).unwrap();
        }
        if spent {
            self.svc.mutate(SLUG, |ledger, now| {
                ledger.record_run(RunRecord {
                    id: "spent".into(),
                    at_ms: now - 2 * HOUR_MS,
                    cost_usd: Some(2.0),
                    ..RunRecord::default()
                });
                true
            });
        }
    }
}

fn look(subject: &str, evidence_at_ms: u64) -> Selection {
    Selection {
        rung: Rung::Demand,
        kind: WorkKind::Respond,
        action: Pick::Look,
        subject: subject.into(),
        reason: format!("{subject} waits"),
        because: format!("{subject} waits"),
        evidence_at_ms,
        guess: false,
    }
}

// ---- one pick, one turn --------------------------------------------------------

#[test]
fn one_pick_of_a_look_is_one_attempt_and_the_next_pick_is_new_work() {
    let fx = Fx::new();
    let now = now_ms();
    let pick = look("pull_requests:review:41#d41", now - DAY_MS);

    let first = fx.claim(&pick, "r1", now).unwrap();
    let started = first.attempt().clone();
    assert_eq!(started.state, AttemptState::Running);
    assert_eq!(
        (started.action, started.subject.as_str()),
        (AttemptAction::Look, pick.subject.as_str())
    );
    assert_eq!(started.target, format!("{}/t0", pick.evidence_at_ms));
    assert_eq!(started.launched_by, Some(DecisionMode::Automatic));
    // What recovery finds it by.
    assert_eq!(started.evidence.run.as_deref(), Some("r1"));

    // The same pick again while it runs: it shares the attempt, nothing
    // starts, and the pick is noted so the picker moves on.
    assert!(!fx.picked(&pick.subject));
    assert_eq!(
        fx.claim(&pick, "r2", now).unwrap_err(),
        RunSkip::AlreadyRunning
    );
    assert!(fx.picked(&pick.subject));
    assert_eq!(fx.effects(started.id), [ReceiptEffect::Launched]);

    // It came back: its cost is on the receipt that settled it.
    let done = settle(first, true, "its answer was applied", Some(1_500)).unwrap();
    assert_eq!(
        (done.state, done.cost_micros),
        (AttemptState::Verified, Some(1_500))
    );
    assert_eq!(
        fx.effects(started.id),
        [ReceiptEffect::Launched, ReceiptEffect::Verified]
    );

    // The next pick of the same subject is the next turn: new work.
    let next = fx.claim(&pick, "r3", now + 1).unwrap();
    let second = next.attempt().clone();
    assert_eq!(
        second.target,
        format!("{}/t{}", pick.evidence_at_ms, started.id)
    );
    assert_eq!(second.generation, 1);
    // A look that failed for a reason of its own ends its turn too.
    settle(next, false, "the look failed", Some(700));
    let third = fx.claim(&pick, "r4", now + 2).unwrap();
    assert_eq!(
        third.attempt().target,
        format!("{}/t{}", pick.evidence_at_ms, second.id)
    );
    // Newer evidence is new work as well.
    let newer = look(&pick.subject, now);
    settle(third, true, "its answer was applied", None);
    let fresh = fx.claim(&newer, "r5", now + 3).unwrap();
    assert!(fresh.attempt().target.starts_with(&format!("{now}/t")));
}

#[test]
fn a_look_cut_off_keeps_its_turn_and_is_not_started_again_blindly() {
    let fx = Fx::new();
    let now = now_ms();
    let pick = look("focus:f1", now - DAY_MS);

    // The quit ends its task while it runs.
    let cut = fx.claim(&pick, "r1", now).unwrap();
    let id = cut.attempt().id;
    drop(cut);
    let cut = fx.svc.store().attempt(SLUG, id).unwrap();
    assert_eq!(
        (cut.state, cut.note.as_deref()),
        (AttemptState::Failed, Some(CUT_OFF))
    );

    // Picked again at once: the same turn, which waits; nothing starts,
    // and the pick is noted so the picker passes it over meanwhile.
    assert_eq!(
        fx.claim(&pick, "r2", now + 1).unwrap_err(),
        RunSkip::NothingNew
    );
    assert!(fx.picked(&pick.subject));
    assert_eq!(fx.looks(&pick.subject).len(), 1);

    // After the wait, the same turn's next try.
    let later = now_ms() + RETRY_AFTER_FAILURE_MS + 1;
    let again = fx.claim(&pick, "r3", later).unwrap();
    assert_eq!(again.attempt().target, cut.target);
    assert_eq!(again.attempt().generation, 2);
}

// ---- the check right before it runs -----------------------------------------------

#[test]
fn a_look_stops_right_before_it_runs_when_doppel_may_not_start_it() {
    let fx = Fx::new();
    let now = now_ms();
    let pick = look("ci:build#d1", now - DAY_MS);

    // Paused after the pick.
    fx.svc.mutate(SLUG, |ledger, _| {
        ledger.paused = true;
        true
    });
    assert_eq!(fx.claim(&pick, "r1", now).unwrap_err(), RunSkip::Disabled);
    fx.svc.mutate(SLUG, |ledger, _| {
        ledger.paused = false;
        true
    });
    // The day's budget spent meanwhile.
    fx.budget_spent(true);
    assert_eq!(fx.claim(&pick, "r2", now).unwrap_err(), RunSkip::Disabled);
    // Switched off.
    {
        let store = fx.state.config_store.lock().unwrap();
        let mut cfg = store.read_config().unwrap();
        cfg.doppel.enabled = false;
        cfg.doppel.daily_budget_cents = 0;
        store.write_config(&cfg).unwrap();
    }
    assert_eq!(fx.claim(&pick, "r3", now).unwrap_err(), RunSkip::Disabled);

    // None of them was paid for, and none was noted as picked: the
    // picker's own gates see the same.
    let stopped = fx.looks(&pick.subject);
    assert_eq!(stopped.len(), 3);
    for attempt in &stopped {
        assert_eq!(attempt.state, AttemptState::Cancelled);
        assert_eq!(fx.effects(attempt.id), [ReceiptEffect::Cancelled]);
    }
    assert!(!fx.picked(&pick.subject));

    // Allowed again: the same turn starts.
    {
        let store = fx.state.config_store.lock().unwrap();
        let mut cfg = store.read_config().unwrap();
        cfg.doppel.enabled = true;
        store.write_config(&cfg).unwrap();
    }
    let go = fx.claim(&pick, "r4", now).unwrap();
    assert_eq!(go.attempt().target, stopped[0].target);
}

#[test]
fn what_is_read_right_before_the_launch_decides_each_source() {
    let source = |provenance| AttemptSource {
        source: SourceRef {
            provenance,
            ..SourceRef::default()
        },
        state: SourceState::Active,
        ..AttemptSource::default()
    };
    let own = source(Provenance::Automatic);
    let on = LaunchNow {
        enabled: true,
        ..LaunchNow::default()
    };
    assert_eq!(launch_grant(on, &own), Grant::Allowed);
    for held in [
        LaunchNow {
            enabled: false,
            ..on
        },
        LaunchNow { paused: true, ..on },
        LaunchNow {
            budget_spent: true,
            ..on
        },
        LaunchNow { muted: true, ..on },
        LaunchNow {
            research: Some(Autonomy::Off),
            ..on
        },
    ] {
        assert_eq!(launch_grant(held, &own), Grant::Blocked, "{held:?}");
    }
    // A stronger step whose stage now asks first waits for the owner.
    let ask = LaunchNow {
        research: Some(Autonomy::Ask),
        ..on
    };
    assert_eq!(launch_grant(ask, &own), Grant::NeedsOwner);
    let auto = LaunchNow {
        research: Some(Autonomy::Auto),
        ..on
    };
    assert_eq!(launch_grant(auto, &own), Grant::Allowed);
    // Outside text carries nothing.
    assert_eq!(
        launch_grant(on, &source(Provenance::Outside)),
        Grant::Blocked
    );
}

#[test]
fn a_session_at_work_is_followed_and_what_cannot_be_told_waits() {
    let session = |id: &str, state: &str| -> TrackedSession {
        serde_json::from_value(serde_json::json!({
            "session_id": id,
            "project_slug": SLUG,
            "kind": "claude-code",
            "created_at_unix_ms": 1,
            "last_prompt_text": format!("task of {id}"),
            "last_state": state,
        }))
        .unwrap()
    };
    let idle = [session("s1", "idle")];
    let working = [session("s2", "working")];
    let none = |_: &str| None;
    assert_eq!(
        project_overlap(Some(idle.as_slice()), SLUG, none, false),
        Overlap::Clear
    );
    assert!(matches!(
        project_overlap(Some(working.as_slice()), SLUG, none, false),
        Overlap::Covered(_)
    ));
    // The live state wins over the one it was saved with.
    assert_eq!(
        project_overlap(
            Some(working.as_slice()),
            SLUG,
            |_: &str| Some(AgentState::Idle),
            false
        ),
        Overlap::Clear
    );
    // Another project's session is not this one's.
    assert_eq!(
        project_overlap(Some(working.as_slice()), "other", none, false),
        Overlap::Clear
    );
    // Sessions that cannot be read, or a look beside a step: it waits.
    assert!(matches!(
        project_overlap(None, SLUG, none, false),
        Overlap::Ambiguous(_)
    ));
    assert!(matches!(
        project_overlap(Some(idle.as_slice()), SLUG, none, true),
        Overlap::Ambiguous(_)
    ));
}
