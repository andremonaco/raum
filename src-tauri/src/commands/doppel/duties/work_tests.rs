//! The work kinds' paid step on canned runs (plan 60, P6.0): the picker
//! hands a duty's id to its step, one step runs at a time across the app,
//! a step that must wait says until when, and a click on a duty this build
//! does not have is answered with a sentence.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use raum_core::agent::AgentKind;
use raum_core::config::DoppelConfig;
use raum_core::doppel::duty::work::{self, Tier};
use raum_core::doppel::duty::{Actor, NewDuty, Opened};
use raum_core::doppel::situation::Action;
use raum_core::doppel::{
    ActivityKind, Duty, DutyFilter, DutyKind, DutyState, RunOutcome, RunRecord, RunUsage,
};
use raum_core::store::ConfigStore;

use super::super::pick::pick_in;
use super::super::service::{DoppelService, now_ms};
use super::work::{StepEnv, StepOut, StepRun, act, run_step, start_step};
use crate::state::AppHandleState;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const HOUR_MS: u64 = 60 * 60 * 1000;

/// Canned step runs; the app's state without an app.
#[derive(Clone)]
struct TestEnv {
    state: Arc<AppHandleState>,
    /// What each run was handed: its stdin (the prompt).
    ran: Arc<Mutex<Vec<String>>>,
    /// Answers, taken in order; none left: a summary.
    answers: Arc<Mutex<VecDeque<Result<serde_json::Value, String>>>>,
    /// While set, a run waits until it is notified.
    hold: Arc<Mutex<Option<Arc<tokio::sync::Notify>>>>,
}

impl StepEnv for TestEnv {
    type Busy = ();

    fn with_state<T>(&self, f: impl FnOnce(&AppHandleState) -> T) -> T {
        f(&self.state)
    }

    fn changed(&self, _slug: &str) {}

    fn busy(&self, _svc: &DoppelService, _slug: &str, _detail: &str, _auto: bool) {}

    fn harness(
        &self,
        _cfg: &DoppelConfig,
        _default: Option<AgentKind>,
        _tier: Tier,
    ) -> Option<AgentKind> {
        Some(AgentKind::ClaudeCode)
    }

    fn run(
        &self,
        _svc: &DoppelService,
        run: StepRun,
        _timeout: Duration,
    ) -> impl Future<Output = StepOut> + Send {
        self.ran
            .lock()
            .unwrap()
            .push(run.spec.stdin.clone().unwrap_or_default());
        let answer = self
            .answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Ok(serde_json::json!({"summary": "It needs a reply."})));
        let hold = self.hold.lock().unwrap().clone();
        async move {
            if let Some(hold) = hold {
                hold.notified().await;
            }
            StepOut {
                answer,
                usage: RunUsage {
                    cost_usd: Some(0.002),
                    ..RunUsage::default()
                },
                ms: 5,
            }
        }
    }
}

/// Projects with doppel switched on and understood, a doppel store, canned
/// runs.
struct Fixture {
    _dir: tempfile::TempDir,
    svc: DoppelService,
    env: TestEnv,
}

impl Fixture {
    fn with(slugs: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = ConfigStore::new(dir.path().join("config"));
        config.ensure_layout().unwrap();
        for slug in slugs {
            let root = dir.path().join(slug);
            std::fs::create_dir_all(&root).unwrap();
            let mut project = raum_core::project::project_with_defaults(slug, root);
            project.slug = (*slug).to_string();
            config.write_project(&project).unwrap();
        }
        let mut cfg = config.read_config().unwrap();
        cfg.doppel.enabled = true;
        config.write_config(&cfg).unwrap();
        let svc = DoppelService::with_root(&dir.path().join("doppel"));
        for slug in slugs {
            // The first overview was shown: elective work may start.
            svc.mutate(slug, |ledger, now| {
                ledger.understanding.overview.shown_ms = now;
                true
            });
        }
        let env = TestEnv {
            state: Arc::new(AppHandleState {
                config_store: std::sync::Mutex::new(config),
                ..AppHandleState::default()
            }),
            ran: Arc::default(),
            answers: Arc::default(),
            hold: Arc::default(),
        };
        Self {
            _dir: dir,
            svc,
            env,
        }
    }

    fn open(&self, slug: &str, kind: DutyKind, subject: &str, title: &str) -> Duty {
        let now = now_ms();
        let new = NewDuty {
            created_at_ms: Some(now - 2 * DAY_MS),
            ..work::new_duty(kind, subject, title, now).unwrap()
        };
        match self.svc.store().open_duty(slug, new, now).unwrap() {
            Opened::New(duty) => duty,
            other => panic!("not opened: {other:?}"),
        }
    }

    fn duty(&self, slug: &str, id: &str) -> Duty {
        self.svc
            .store()
            .duties(slug, DutyFilter::All)
            .into_iter()
            .find(|d| d.id == id)
            .unwrap()
    }

    fn pick(&self) -> super::super::pick::Picked {
        pick_in(&self.svc, &self.env.state, now_ms())
    }
}

#[test]
fn the_chosen_duty_id_reaches_its_step_through_the_heartbeat() {
    let fx = Fixture::with(&["a", "b"]);
    let tidy = fx.open("a", DutyKind::Tidy, "tidy:2026-12-04", "A tidy pass");
    let respond = fx.open("b", DutyKind::Respond, "issue:12", "#12 “Crash on resize”");

    // The beat's pick: someone waiting comes before a tidy pass.
    let picked = fx.pick();
    let (slug, selection) = picked.chosen.clone().expect("a step is picked");
    assert_eq!(slug, "b");
    assert_eq!(
        selection.action,
        Action::DutyStep {
            duty_id: respond.id.clone()
        }
    );
    assert!(picked.changed.is_empty());

    let handle = start_step(&fx.svc, &fx.env, slug, selection.clone()).expect("it starts");
    tauri::async_runtime::block_on(handle).unwrap();
    assert!(!fx.svc.duty_step_in_flight(), "released when it ended");

    // The step was told why it runs, and about this duty.
    let ran = fx.env.ran.lock().unwrap().clone();
    assert_eq!(ran.len(), 1);
    assert!(ran[0].contains("# This run\nThis run: help someone who is waiting, because"));
    assert!(ran[0].contains("#12 “Crash on resize”"));

    // Its run names the duty; the duty took the answer and counts the run.
    let ledger = fx.svc.ledger("b");
    let run = ledger.runs.last().unwrap();
    assert_eq!(run.duty.as_deref(), Some(respond.id.as_str()));
    assert_eq!(run.kind, Some(ActivityKind::Duty));
    assert_eq!(run.selection.as_ref(), Some(&selection));
    assert!(!run.manual && !run.elective && !run.strong);
    assert_eq!(run.outcome, RunOutcome::Changed);
    let after = fx.duty("b", &respond.id);
    assert_eq!(after.runs, 1);
    assert_eq!(after.spent_micros, 2_000);
    assert_eq!(after.result.as_deref(), Some("It needs a reply."));
    assert_eq!(
        (after.state, after.next_actor),
        (DutyState::Waiting, Actor::Developer)
    );
    // The pick was noted for fairness between projects.
    assert!(ledger.situation.last_elective_ms > 0);

    // The tidy duty in the other project is untouched, and no run there.
    assert_eq!(fx.duty("a", &tidy.id), tidy);
    assert!(fx.svc.ledger("a").runs.is_empty());

    // The next pick goes to the tidy pass: the answered duty wants no step.
    let next = fx.pick().chosen.unwrap();
    assert_eq!(
        next.1.action,
        Action::DutyStep {
            duty_id: tidy.id.clone()
        }
    );
}

#[test]
fn only_one_paid_duty_step_runs_at_a_time() {
    let fx = Fixture::with(&["a", "b"]);
    let first = fx.open("a", DutyKind::Respond, "issue:1", "#1 “One”");
    let second = fx.open("b", DutyKind::Respond, "issue:2", "#2 “Two”");
    let hold = Arc::new(tokio::sync::Notify::new());
    *fx.env.hold.lock().unwrap() = Some(hold.clone());

    let (slug, selection) = fx.pick().chosen.unwrap();
    let handle = start_step(&fx.svc, &fx.env, slug, selection.clone()).unwrap();
    assert!(fx.svc.duty_step_in_flight());

    // While it runs, no other step starts, and the walk writes nothing.
    let before = (fx.duty("a", &first.id), fx.duty("b", &second.id));
    let picked = fx.pick();
    assert!(
        !matches!(
            picked.chosen.as_ref().map(|(_, s)| &s.action),
            Some(Action::DutyStep { .. })
        ),
        "{picked:?}"
    );
    assert!(picked.changed.is_empty());
    assert_eq!((fx.duty("a", &first.id), fx.duty("b", &second.id)), before);
    let other = raum_core::doppel::Selection {
        action: Action::DutyStep {
            duty_id: second.id.clone(),
        },
        ..selection
    };
    assert!(start_step(&fx.svc, &fx.env, "b".into(), other.clone()).is_none());

    hold.notify_one();
    tauri::async_runtime::block_on(handle).unwrap();
    *fx.env.hold.lock().unwrap() = None;
    assert!(!fx.svc.duty_step_in_flight());
    // Now the other one may.
    let handle = start_step(&fx.svc, &fx.env, "b".into(), other).unwrap();
    tauri::async_runtime::block_on(handle).unwrap();
    assert_eq!(fx.env.ran.lock().unwrap().len(), 2);
}

#[test]
fn a_step_that_had_its_share_today_says_until_when_and_the_walk_goes_on() {
    let fx = Fixture::with(&["a"]);
    let tidy = fx.open("a", DutyKind::Tidy, "tidy:2026-12-04", "A tidy pass");
    // One tidy step a day: it ran two hours ago.
    let ran_at = now_ms() - 2 * HOUR_MS;
    fx.svc.mutate("a", |ledger, _| {
        ledger.record_run(RunRecord {
            id: "r1".into(),
            at_ms: ran_at,
            kind: Some(ActivityKind::Duty),
            duty: Some("an-older-tidy-pass".into()),
            ..RunRecord::default()
        });
        ledger.record_run(RunRecord {
            id: "r2".into(),
            at_ms: ran_at,
            kind: Some(ActivityKind::Duty),
            duty: Some(tidy.id.clone()),
            ..RunRecord::default()
        });
        true
    });
    let picked = fx.pick();
    assert!(
        !matches!(
            picked.chosen.as_ref().map(|(_, s)| &s.action),
            Some(Action::DutyStep { .. })
        ),
        "{picked:?}"
    );
    assert_eq!(picked.changed, ["a"]);
    let after = fx.duty("a", &tidy.id);
    assert_eq!(after.retry_at_ms, Some(ran_at + DAY_MS));
    assert_eq!(after.state, DutyState::Open);
    assert_eq!(
        after.evidence.last().map(|e| e.text.as_str()),
        Some("Had its share today")
    );
    // Asked again before then: nothing new is written.
    let again = fx.pick();
    assert!(again.changed.is_empty());
    assert_eq!(fx.duty("a", &tidy.id), after);
}

#[test]
fn a_failed_step_counts_a_try_and_says_why() {
    let fx = Fixture::with(&["a"]);
    let respond = fx.open("a", DutyKind::Respond, "issue:7", "#7 “Docs typo”");
    fx.env
        .answers
        .lock()
        .unwrap()
        .push_back(Err("claude timed out".into()));
    let why = tauri::async_runtime::block_on(run_step(&fx.svc, &fx.env, "a", &respond.id, None))
        .unwrap_err();
    assert_eq!(why, "claude timed out");
    let after = fx.duty("a", &respond.id);
    assert_eq!((after.attempts, after.runs), (1, 1));
    assert!(after.retry_at_ms.is_some());
    assert_eq!(after.state, DutyState::Open);
    let run = fx.svc.ledger("a").runs.last().cloned().unwrap();
    assert_eq!(run.outcome, RunOutcome::Failed);
    assert_eq!(run.error.as_deref(), Some("claude timed out"));
    // A click: the developer asked for it, no selection.
    assert!(run.manual && run.selection.is_none());
    assert!(fx.env.ran.lock().unwrap()[0].contains("The developer asked for this."));

    // An answer of the wrong shape is a failed try too.
    fx.env
        .answers
        .lock()
        .unwrap()
        .push_back(Ok(serde_json::json!({"verdict": "x"})));
    assert!(
        tauri::async_runtime::block_on(run_step(&fx.svc, &fx.env, "a", &respond.id, None)).is_err()
    );
    assert_eq!(fx.duty("a", &respond.id).attempts, 2);
}

#[test]
fn an_act_on_a_duty_doppel_does_not_have_is_answered_with_a_sentence() {
    let fx = Fixture::with(&["a"]);
    let store = fx.svc.store();
    assert_eq!(
        act(store, "a", "nope", "investigate"),
        Err("doppel no longer has that.".to_string())
    );
    let respond = fx.open("a", DutyKind::Respond, "issue:7", "#7 “Docs typo”");
    assert_eq!(
        act(store, "a", &respond.id, "investigate"),
        Err("That is not offered here.".to_string())
    );
    let gone = run_step(&fx.svc, &fx.env, "a", "nope", None);
    assert_eq!(
        tauri::async_runtime::block_on(gone),
        Err("doppel no longer has that.".to_string())
    );
}

#[test]
fn an_answer_to_a_duty_that_moved_on_is_counted_but_not_taken() {
    let fx = Fixture::with(&["a"]);
    let respond = fx.open("a", DutyKind::Respond, "issue:7", "#7 “Docs typo”");
    let hold = Arc::new(tokio::sync::Notify::new());
    *fx.env.hold.lock().unwrap() = Some(hold.clone());
    let (slug, selection) = fx.pick().chosen.unwrap();
    let handle = start_step(&fx.svc, &fx.env, slug, selection).unwrap();
    // Once its run is under way, the developer settles it.
    let started = std::time::Instant::now();
    while fx.env.ran.lock().unwrap().is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the run never started"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    fx.svc
        .store()
        .update_duty("a", &respond.id, now_ms(), |d| {
            d.state = DutyState::Done;
            d.next_actor = Actor::Developer;
            true
        })
        .unwrap();
    hold.notify_one();
    tauri::async_runtime::block_on(handle).unwrap();
    let after = fx.duty("a", &respond.id);
    assert_eq!(after.state, DutyState::Done);
    assert_eq!((after.runs, after.attempts), (1, 0));
    assert_eq!(after.result, None);
    let run = fx.svc.ledger("a").runs.last().cloned().unwrap();
    assert_eq!(run.outcome, RunOutcome::Nothing);
    assert_eq!(run.duty.as_deref(), Some(respond.id.as_str()));
}
