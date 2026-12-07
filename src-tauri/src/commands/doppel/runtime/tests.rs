use raum_core::doppel::runtime::MIN_GAP_MS;

use super::*;
use crate::commands::doppel::DoppelService;

const NOW: u64 = 1_796_000_000_000;
const MIN: u64 = 60 * 1000;
const HOUR: u64 = 60 * MIN;

#[test]
fn quitting_marks_doppel_alive_once() {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    assert!(svc.record_quit(NOW));
    assert_eq!(svc.store().runtime_ms(KEY_ALIVE), NOW);
    // Only the first quit counts.
    assert!(!svc.record_quit(NOW + MIN));
    assert_eq!(svc.store().runtime_ms(KEY_ALIVE), NOW);
}

#[test]
fn restarting_stores_one_gap_from_the_last_alive_mark() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    // A first start ever: nothing to store.
    begin(&store, NOW - 5 * HOUR);
    assert!(store.gaps_between(0, NOW).is_empty());
    assert_eq!(store.runtime_ms(KEY_ALIVE), NOW - 5 * HOUR);
    // It ran until three hours ago (a tick, or the quit).
    mark_alive(&store, NOW - 3 * HOUR);
    begin(&store, NOW);
    let gaps = store.gaps_between(0, NOW);
    assert_eq!(
        gaps.iter()
            .map(|g| (g.from_ms, g.to_ms))
            .collect::<Vec<_>>(),
        [(NOW - 3 * HOUR, NOW)]
    );
    assert_eq!(store.runtime_ms(KEY_ALIVE), NOW);
    // A restart shorter than the threshold is no second gap.
    begin(&store, NOW + MIN_GAP_MS - 1);
    assert_eq!(store.gaps_between(0, NOW + HOUR).len(), 1);
}

mod catch_up {
    use super::*;
    use raum_core::doppel::duty::evolve::{STEP_EXPLORING, STEP_OFFERED};
    use raum_core::doppel::duty::{Actor, DutyState, NewDuty, Opened};
    use raum_core::doppel::{DoppelItem, ItemStatus};

    fn card(id: &str, requested: bool, running: bool) -> DoppelItem {
        DoppelItem {
            id: id.into(),
            title: format!("card {id}"),
            status: ItemStatus::Open,
            research_requested: requested,
            research_running: running,
            ..DoppelItem::default()
        }
    }

    #[test]
    fn an_investigation_the_developer_asked_for_that_was_cut_off_is_started_again_once() {
        let mut done = card("c2", true, true);
        done.research = Some("It is fine.".into());
        let mut closed = card("c3", true, true);
        closed.status = ItemStatus::Dismissed;
        let mut ledger = Ledger {
            items: vec![
                card("c1", true, true),
                // Has its report, or was closed meanwhile.
                done,
                closed,
                // doppel's own investigation of a card nobody asked about.
                card("c4", false, true),
                // Asked for, not running: it failed, or never started.
                card("c5", true, false),
            ],
            ..Ledger::default()
        };
        assert_eq!(
            cut_off_research(&mut ledger),
            [("c1".to_string(), "card c1".to_string())]
        );
        assert!(ledger.items.iter().all(|i| !i.research_running));
        // The next start has nothing left to start again.
        assert!(cut_off_research(&mut ledger).is_empty());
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

/// What the quit left owed on fixes (the publisher's own steps are
/// tested in `publish_tests.rs`, including a cut-off review and push).
mod owed_after_a_start {
    use super::*;
    use raum_core::doppel::publish::Destination;
    use raum_core::doppel::{DoppelItem, ItemStatus};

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
            owed(&ledger, busy),
            [PublishKind::Fix("a1".into()), PublishKind::Fix("a2".into()),]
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
