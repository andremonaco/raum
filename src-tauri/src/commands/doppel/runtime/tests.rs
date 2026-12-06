use raum_core::doppel::ActivityKind;
use raum_core::doppel::runtime::MIN_GAP_MS;

use super::*;
use crate::commands::doppel::DoppelService;

const NOW: u64 = 1_796_000_000_000;
const MIN: u64 = 60 * 1000;
const HOUR: u64 = 60 * MIN;

#[test]
fn shutdown_records_what_was_running() {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    svc.board().begin(
        "app",
        ActivityKind::Researching,
        Some("ab12cd"),
        None,
        false,
        NOW - 5 * MIN,
    );
    svc.board()
        .begin("web", ActivityKind::Looking, None, None, true, NOW - MIN);
    assert!(svc.record_quit(NOW));
    let store = svc.store();
    assert_eq!(store.runtime_ms(KEY_QUIT), NOW);
    let running: Vec<Interrupted> =
        serde_json::from_str(&store.runtime_get(KEY_INTERRUPTED).unwrap()).unwrap();
    let got: Vec<(&str, ActivityKind, Option<&str>, bool)> = running
        .iter()
        .map(|i| {
            (
                i.project.as_str(),
                i.activity.kind,
                i.activity.item_id.as_deref(),
                i.activity.auto,
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("app", ActivityKind::Researching, Some("ab12cd"), false),
            ("web", ActivityKind::Looking, None, true),
        ]
    );
    // Only the first quit counts: the board empties as runs are killed,
    // and a second exit event must not overwrite what was cut off.
    assert!(!svc.record_quit(NOW + MIN));
    assert_eq!(store.runtime_ms(KEY_QUIT), NOW);
}

#[test]
fn restarting_stores_one_gap() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    // A first start ever: nothing to store.
    let first = begin(&store, NOW - 5 * HOUR);
    assert!(first.gap.is_none() && first.interrupted.is_empty());
    assert_eq!(store.runtime_ms(KEY_ALIVE), NOW - 5 * HOUR);
    // It ran, then quit with an investigation in flight.
    mark_alive(&store, NOW - 3 * HOUR - MIN);
    let cut = Interrupted {
        project: "app".into(),
        activity: raum_core::doppel::DoppelActivity {
            kind: ActivityKind::Researching,
            item_id: Some("ab12cd".into()),
            detail: None,
            auto: false,
            started_at_ms: NOW - 3 * HOUR - 2 * MIN,
        },
    };
    record_stop(&store, vec![cut.clone()], NOW - 3 * HOUR);
    // Started again three hours later: one clean gap from the quit.
    let started = begin(&store, NOW);
    let gap = started.gap.expect("a gap");
    assert_eq!(
        (gap.from_ms, gap.to_ms, gap.clean),
        (NOW - 3 * HOUR, NOW, true)
    );
    assert_eq!(gap.interrupted, std::slice::from_ref(&cut));
    assert_eq!(started.interrupted, [cut]);
    assert_eq!(store.gaps_between(0, NOW), [gap]);
    // What was cut off is taken once; doppel is alive from now.
    assert_eq!(store.runtime_get(KEY_INTERRUPTED), None);
    assert_eq!(store.runtime_ms(KEY_ALIVE), NOW);
    // A restart a minute later is no second gap.
    let again = begin(&store, NOW + MIN);
    assert!(again.gap.is_none() && again.interrupted.is_empty());
    assert_eq!(store.gaps_between(0, NOW + MIN).len(), 1);
}

#[test]
fn a_crash_is_an_unclean_gap_from_the_last_tick() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    begin(&store, NOW - 10 * HOUR);
    record_stop(&store, Vec::new(), NOW - 9 * HOUR);
    begin(&store, NOW - 8 * HOUR);
    mark_alive(&store, NOW - 2 * HOUR);
    // No quit was recorded after the last tick.
    let gap = begin(&store, NOW).gap.expect("a gap");
    assert_eq!(
        (gap.from_ms, gap.to_ms, gap.clean),
        (NOW - 2 * HOUR, NOW, false)
    );
    // A short restart after a quit stores nothing, but still hands over
    // what the quit cut off.
    let cut = Interrupted {
        project: "app".into(),
        activity: raum_core::doppel::DoppelActivity {
            kind: ActivityKind::Looking,
            item_id: None,
            detail: None,
            auto: true,
            started_at_ms: NOW,
        },
    };
    record_stop(&store, vec![cut.clone()], NOW + MIN);
    let short = begin(&store, NOW + MIN + MIN_GAP_MS - 1);
    assert!(short.gap.is_none());
    assert_eq!(short.interrupted, [cut]);
}

mod catch_up {
    use super::*;
    use raum_core::config::{DoppelConfig, DoppelRoutine};
    use raum_core::doppel::duty::evolve::{STEP_EXPLORING, STEP_OFFERED};
    use raum_core::doppel::duty::{Actor, DutyState, NewDuty, Opened};
    use raum_core::doppel::sources::{RoutineRun, SourceState};
    use raum_core::doppel::{DoppelActivity, DoppelItem, DutyKind, ItemStatus};

    const DAY: u64 = 24 * HOUR;

    fn activity(kind: ActivityKind, item: Option<&str>, auto: bool) -> DoppelActivity {
        DoppelActivity {
            kind,
            item_id: item.map(str::to_string),
            detail: None,
            auto,
            started_at_ms: NOW - 4 * HOUR,
        }
    }

    fn cut(project: &str, kind: ActivityKind, item: Option<&str>, auto: bool) -> Interrupted {
        Interrupted {
            project: project.into(),
            activity: activity(kind, item, auto),
        }
    }

    fn card(id: &str, requested: bool, research: Option<&str>) -> DoppelItem {
        DoppelItem {
            id: id.into(),
            title: format!("card {id}"),
            status: ItemStatus::Open,
            research_requested: requested,
            research: research.map(str::to_string),
            ..DoppelItem::default()
        }
    }

    fn ledger_with(items: Vec<DoppelItem>) -> Ledger {
        Ledger {
            items,
            ..Ledger::default()
        }
    }

    #[test]
    fn user_requested_research_cut_off_is_started_again_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        begin(&store, NOW - 10 * HOUR);
        mark_alive(&store, NOW - 5 * HOUR);
        let research = cut("app", ActivityKind::Researching, Some("c1"), false);
        // Listed twice (two entries on the board): one rerun.
        record_stop(&store, vec![research.clone(), research], NOW - 5 * HOUR);
        let ledger = ledger_with(vec![card("c1", true, None)]);
        let started = begin(&store, NOW);
        assert_eq!(
            cut_offs(&started.interrupted, |_| ledger.clone()),
            [CutOff::Rerun {
                project: "app".into(),
                item_id: "c1".into(),
                title: "card c1".into(),
            }]
        );
        // The next start has nothing left to start again.
        let again = begin(&store, NOW + HOUR);
        assert!(cut_offs(&again.interrupted, |_| ledger.clone()).is_empty());
        // One that already has its report, or was closed meanwhile, is not
        // started again.
        let interrupted = [cut("app", ActivityKind::Researching, Some("c1"), false)];
        let done = ledger_with(vec![card("c1", true, Some("It is fine."))]);
        assert!(cut_offs(&interrupted, |_| done.clone()).is_empty());
        let mut closed = card("c1", true, None);
        closed.status = ItemStatus::Dismissed;
        assert!(cut_offs(&interrupted, |_| ledger_with(vec![closed.clone()])).is_empty());
    }

    #[test]
    fn an_automatic_run_cut_off_is_only_listed() {
        let ledger = ledger_with(vec![card("c2", false, None)]);
        let interrupted = [
            // doppel's own investigation of a card nobody asked about.
            cut("app", ActivityKind::Researching, Some("c2"), true),
            cut("app", ActivityKind::Looking, None, true),
            cut("app", ActivityKind::Studying, None, true),
            cut("app", ActivityKind::Scouting, None, true),
            cut("app", ActivityKind::Reflecting, None, true),
            // A card that is gone.
            cut("app", ActivityKind::Researching, Some("gone"), false),
        ];
        assert!(cut_offs(&interrupted, |_| ledger.clone()).is_empty());
        // They stay listed on the gap.
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        begin(&store, NOW - 10 * HOUR);
        record_stop(&store, interrupted.to_vec(), NOW - 5 * HOUR);
        let gap = begin(&store, NOW).gap.unwrap();
        assert_eq!(gap.interrupted, interrupted);
    }

    #[test]
    fn a_fix_cut_off_is_said_and_never_retried() {
        let ledger = ledger_with(vec![card("c3", false, None)]);
        let found = cut_offs(
            &[cut("app", ActivityKind::StartingFix, Some("c3"), true)],
            |_| ledger.clone(),
        );
        assert_eq!(
            found,
            [CutOff::Fix {
                project: "app".into(),
                item_id: "c3".into(),
                title: "card c3".into(),
            }]
        );
        assert_eq!(found[0].caught_up(5).what, CaughtUpKind::Fix);
    }

    fn open(svc: &DoppelService, subject: &str, due: Option<u64>) -> String {
        let new = NewDuty {
            kind: DutyKind::Verify,
            subject: subject.into(),
            title: format!("check {subject}"),
            state: DutyState::Waiting,
            next_actor: Actor::Outside,
            due_ms: due,
            ..NewDuty::default()
        };
        match svc.store().open_duty("app", new, NOW - 2 * DAY).unwrap() {
            Opened::New(d) => d.id,
            other => panic!("{other:?}"),
        }
    }

    /// Every duty of `app` as stored, serialised.
    fn rows(svc: &DoppelService) -> Vec<String> {
        svc.store()
            .duties("app", DutyFilter::All)
            .iter()
            .map(|d| serde_json::to_string(d).unwrap())
            .collect()
    }

    #[test]
    fn duties_due_inside_the_gap_are_listed_and_left_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        let late = open(&svc, "e2e@abc", Some(NOW - 3 * HOUR));
        open(&svc, "lint@abc", Some(NOW + DAY));
        open(&svc, "undated", None);
        let gap = RuntimeGap {
            id: 1,
            from_ms: NOW - 6 * HOUR,
            to_ms: NOW,
            clean: true,
            interrupted: Vec::new(),
            caught_up: Vec::new(),
        };
        let before = rows(&svc);
        let cfg = DoppelConfig::default();
        let found = gather(&svc, &[("app".to_string(), cfg)], &gap, 0);
        assert_eq!(
            found,
            [raum_core::doppel::runtime::CaughtUp {
                project: "app".into(),
                what: CaughtUpKind::Duty,
                due_ms: NOW - 3 * HOUR,
                note: "check e2e@abc".into(),
                id: Some(late),
            }]
        );
        assert_eq!(rows(&svc), before, "the duty rows are untouched");
    }

    #[test]
    fn a_routine_that_fell_into_the_gap_is_gathered() {
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        let routine = DoppelRoutine {
            name: "staging green".into(),
            schedule: "every 2 hours".into(),
            instruction: "check staging".into(),
            ..DoppelRoutine::default()
        };
        let id = routine.id();
        SourceState::update(&svc.sources_path("app"), |s| {
            s.routines.insert(
                id,
                RoutineRun {
                    since_ms: NOW - 7 * HOUR,
                    last_fired_ms: NOW - 7 * HOUR,
                },
            );
        });
        let cfg = DoppelConfig {
            routines: vec![routine],
            ..DoppelConfig::default()
        };
        let gap = RuntimeGap {
            id: 1,
            from_ms: NOW - 6 * HOUR,
            to_ms: NOW,
            clean: true,
            interrupted: Vec::new(),
            caught_up: Vec::new(),
        };
        let found = gather(&svc, &[("app".to_string(), cfg.clone())], &gap, 0);
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].what, found[0].due_ms, found[0].note.as_str()),
            (CaughtUpKind::Routine, NOW - 5 * HOUR, "staging green")
        );
        // Muted, it does not fire, so it is not listed either.
        let muted = DoppelConfig {
            muted: vec![cfg.routines[0].id()],
            ..cfg
        };
        assert!(gather(&svc, &[("app".to_string(), muted)], &gap, 0).is_empty());
    }

    #[test]
    fn an_exploration_cut_off_goes_back_for_a_click() {
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        let new = NewDuty {
            kind: DutyKind::Evolve,
            subject: "explore:general:2026-12-01".into(),
            title: "Ideas for this project".into(),
            state: DutyState::Waiting,
            next_actor: Actor::Doppel,
            step: STEP_EXPLORING.into(),
            ..NewDuty::default()
        };
        let Opened::New(duty) = svc.store().open_duty("app", new, NOW - HOUR).unwrap() else {
            panic!("not opened");
        };
        // One changed after this start began is left alone: a click now.
        assert_eq!(release_explorations(&svc, "app", NOW - 2 * HOUR), 0);
        assert_eq!(release_explorations(&svc, "app", NOW), 1);
        let after = svc
            .store()
            .duties("app", DutyFilter::Live)
            .into_iter()
            .find(|d| d.id == duty.id)
            .unwrap();
        assert_eq!(after.step, STEP_OFFERED);
        assert_eq!(after.next_actor, Actor::Developer);
        assert!(after.result.unwrap().contains("raum quit while it ran"));
        // Nothing is left to release.
        assert_eq!(release_explorations(&svc, "app", NOW), 0);
    }
}

/// What the quit left owed on fixes and lines (the publisher's own steps are
/// tested in `publish_tests.rs`, including a cut-off review and push).
mod owed_after_a_start {
    use super::*;
    use raum_core::doppel::publish::Destination;
    use raum_core::doppel::{Convention, DoppelItem, ItemStatus};

    fn dest() -> Destination {
        Destination {
            url: "https://example.com/o/r.git".into(),
            branch: "doppel/fix".into(),
            base: "main".into(),
        }
    }

    fn fix(id: &str, session: &str) -> DoppelItem {
        DoppelItem {
            id: id.into(),
            status: ItemStatus::Landed,
            fix_destination: Some(dest()),
            fix_worktree: Some(format!("/wt/{id}")),
            fix_branch: Some(format!("doppel/fix-{id}")),
            fix_session: Some(session.into()),
            ..DoppelItem::default()
        }
    }

    fn line(id: &str, state: ConventionState) -> Convention {
        Convention {
            id: id.into(),
            state,
            answered_at_ms: NOW - HOUR,
            ..Convention::default()
        }
    }

    fn committed(id: &str, state: ConventionState) -> Convention {
        Convention {
            branch: Some(format!("doppel/convention-{id}")),
            worktree: Some(format!("/wt/c{id}")),
            destination: Some(dest()),
            ..line(id, state)
        }
    }

    #[test]
    fn a_fix_whose_session_rests_or_is_gone_is_published_after_a_start() {
        let ledger = Ledger {
            items: vec![
                // Finished while raum was closed, or its review was cut off.
                fix("a1", "s-rest"),
                // Its pane was closed: nothing will end a turn there again.
                fix("a2", "s-gone"),
                // Still working, or waiting on the developer: its turn's end
                // comes and publishes it.
                fix("a3", "s-work"),
                fix("a4", "s-wait"),
                // Left to the developer, turned down, closed, or not one raum
                // publishes (no destination).
                DoppelItem {
                    fix_handed_over: true,
                    ..fix("a5", "s-rest")
                },
                DoppelItem {
                    fix_declined: true,
                    status: ItemStatus::Open,
                    ..fix("a6", "s-rest")
                },
                DoppelItem {
                    status: ItemStatus::Done,
                    ..fix("a7", "s-rest")
                },
                DoppelItem {
                    fix_destination: None,
                    ..fix("a8", "s-rest")
                },
            ],
            ..Ledger::default()
        };
        let busy = |s: &str| matches!(s, "s-work" | "s-wait");
        assert_eq!(
            owed(&ledger, NOW, busy),
            [
                Owed::Publish(PublishKind::Fix("a1".into())),
                Owed::Publish(PublishKind::Fix("a2".into())),
            ]
        );
    }

    #[test]
    fn an_allowed_line_cut_off_is_published_or_made_again() {
        let ledger = Ledger {
            conventions: vec![
                // Committed, its review or push cut off.
                committed("c1", ConventionState::Accepted),
                // Allowed before this start, its commit never made.
                line("c2", ConventionState::Accepted),
                // Allowed after this start: `apply` is running for it now.
                Convention {
                    answered_at_ms: NOW + 1,
                    ..line("c3", ConventionState::Accepted)
                },
                // Pushed, handed over, or not allowed.
                Convention {
                    pushed: Some("abc".into()),
                    ..committed("c4", ConventionState::Opened)
                },
                Convention {
                    handed_over: true,
                    ..committed("c5", ConventionState::Failed)
                },
                line("c6", ConventionState::Proposed),
                committed("c7", ConventionState::Merged),
            ],
            ..Ledger::default()
        };
        assert_eq!(
            owed(&ledger, NOW, |_| false),
            [
                Owed::Publish(PublishKind::Convention("c1".into())),
                Owed::Apply("c2".into()),
            ]
        );
    }

    #[test]
    fn the_first_beat_publishes_what_the_quit_left_owed() {
        let service = include_str!("../service.rs");
        let tick = service
            .split("tokio::time::sleep(HEARTBEAT_TICK)")
            .nth(1)
            .expect("the heartbeat loop");
        let resume = tick.find("runtime::resume_publishing(").expect("resumed");
        assert!(
            resume < tick.find("svc.heartbeat(&handle)").expect("the beat"),
            "before the first beat's work"
        );
    }
}
