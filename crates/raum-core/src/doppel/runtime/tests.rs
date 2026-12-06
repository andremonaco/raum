use super::*;

const NOW: u64 = 1_796_000_000_000;
const MIN: u64 = 60 * 1000;
const HOUR: u64 = 60 * MIN;

#[test]
fn closed_gap_is_none_before_anything_was_recorded() {
    assert_eq!(closed_gap(0, 0, NOW), None);
}

#[test]
fn a_clean_quit_starts_the_gap_at_quit() {
    // The last tick came a little before the quit.
    let alive = NOW - 3 * HOUR - MIN;
    let quit = NOW - 3 * HOUR;
    assert_eq!(closed_gap(alive, quit, NOW), Some((quit, NOW, true)));
    // A quit recorded in the same millisecond as the tick is still clean.
    assert_eq!(closed_gap(quit, quit, NOW), Some((quit, NOW, true)));
}

#[test]
fn an_unclean_stop_starts_the_gap_at_the_last_alive_mark() {
    // It quit cleanly yesterday, ran again, and then stopped without
    // quitting: the gap starts at its last tick.
    let quit = NOW - 30 * HOUR;
    let alive = NOW - 2 * HOUR;
    assert_eq!(closed_gap(alive, quit, NOW), Some((alive, NOW, false)));
    // Never quit cleanly at all.
    assert_eq!(closed_gap(alive, 0, NOW), Some((alive, NOW, false)));
}

#[test]
fn short_restarts_are_not_gaps() {
    let quit = NOW - 9 * MIN;
    assert_eq!(closed_gap(quit - MIN, quit, NOW), None);
    // Exactly the threshold counts.
    let quit = NOW - MIN_GAP_MS;
    assert_eq!(closed_gap(quit - MIN, quit, NOW), Some((quit, NOW, true)));
    // A clock that went backwards is no gap.
    assert_eq!(closed_gap(NOW + HOUR, 0, NOW), None);
}

#[test]
fn a_gap_reads_back_what_it_wrote() {
    use crate::doppel::model::ActivityKind;
    let gap = RuntimeGap {
        id: 0,
        from_ms: NOW - HOUR,
        to_ms: NOW,
        clean: true,
        interrupted: vec![Interrupted {
            project: "app".into(),
            activity: DoppelActivity {
                kind: ActivityKind::Researching,
                item_id: Some("ab12cd".into()),
                detail: None,
                auto: false,
                started_at_ms: NOW - 2 * HOUR,
            },
        }],
        caught_up: vec![CaughtUp {
            project: "app".into(),
            what: CaughtUpKind::Duty,
            due_ms: NOW - 30 * MIN,
            note: "CI on main".into(),
            id: Some("d1".into()),
        }],
    };
    let json = serde_json::to_string(&gap).unwrap();
    assert!(json.contains("\"project\":\"app\""), "{json}");
    assert!(json.contains("\"kind\":\"researching\""), "{json}");
    let back: RuntimeGap = serde_json::from_str(&json).unwrap();
    assert_eq!(back, gap);
    // A body without the lists still reads.
    let bare: RuntimeGap = serde_json::from_str(r#"{"fromMs":1,"toMs":2,"clean":false}"#).unwrap();
    assert!(bare.interrupted.is_empty() && bare.caught_up.is_empty());
}

mod catch_up {
    use super::*;
    use crate::doppel::duty::{DutyKind, DutyState};
    use crate::doppel::routines::Schedule;
    use crate::doppel::situation::Focus;

    const DAY: u64 = 24 * HOUR;
    /// 2026-12-01 00:00 UTC, a Tuesday.
    const TUE: u64 = 1_796_083_200_000;

    fn duty(id: &str, state: DutyState, due: Option<u64>, retry: Option<u64>) -> Duty {
        Duty {
            id: id.into(),
            kind: DutyKind::Verify,
            title: format!("duty {id}"),
            state,
            due_ms: due,
            retry_at_ms: retry,
            ..Duty::default()
        }
    }

    #[test]
    fn a_routine_slot_inside_the_gap_is_reported_once() {
        let daily = Schedule::Daily { hour: 9, minute: 0 };
        // Last fired Monday 09:00; raum closed Monday 18:00 to Thursday
        // 08:00: three slots missed, one reported, the first.
        let last = TUE - DAY + 9 * HOUR;
        let (from, to) = (TUE - DAY + 18 * HOUR, TUE + 2 * DAY + 8 * HOUR);
        assert_eq!(missed_slot(daily, last, from, to, 0), Some(TUE + 9 * HOUR));
        // Its slot after the gap: not missed.
        assert_eq!(missed_slot(daily, last, from, TUE + 8 * HOUR, 0), None);
        // Fired after the gap began (it is not late).
        assert_eq!(
            missed_slot(daily, TUE + 9 * HOUR, TUE + 10 * HOUR, TUE + 20 * HOUR, 0),
            None
        );
        let found = caught_up(
            "app",
            &Ledger::default(),
            &[],
            &[RoutineSlot {
                name: "staging green".into(),
                schedule: daily,
                since_ms: last,
            }],
            from,
            to,
            0,
        );
        assert_eq!(
            found,
            [CaughtUp {
                project: "app".into(),
                what: CaughtUpKind::Routine,
                due_ms: TUE + 9 * HOUR,
                note: "staging green".into(),
                id: None,
            }]
        );
    }

    #[test]
    fn duties_due_inside_the_gap_are_listed_and_left_unchanged() {
        let (from, to) = (NOW - 10 * HOUR, NOW);
        let duties = [
            duty("a", DutyState::Open, Some(NOW - 2 * HOUR), None),
            duty(
                "b",
                DutyState::Waiting,
                Some(NOW + DAY),
                Some(NOW - 8 * HOUR),
            ),
            duty("c", DutyState::Done, Some(NOW - 3 * HOUR), None),
            duty("d", DutyState::Open, Some(NOW + HOUR), None),
        ];
        let before = duties.clone();
        let found = caught_up("app", &Ledger::default(), &duties, &[], from, to, 0);
        let got: Vec<(CaughtUpKind, u64, Option<&str>, &str)> = found
            .iter()
            .map(|c| (c.what, c.due_ms, c.id.as_deref(), c.note.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                (CaughtUpKind::Duty, NOW - 8 * HOUR, Some("b"), "duty b"),
                (CaughtUpKind::Duty, NOW - 2 * HOUR, Some("a"), "duty a"),
            ]
        );
        // Nothing is written to a duty: lateness is read, never stored.
        assert_eq!(duties, before);
    }

    #[test]
    fn a_focus_that_expired_in_the_gap_is_listed() {
        let mut ledger = Ledger::default();
        ledger.situation.focus = Some(Focus {
            id: "f00001".into(),
            text: "demo by Friday".into(),
            expires_ms: NOW - HOUR,
            ..Focus::default()
        });
        let found = caught_up("app", &ledger, &[], &[], NOW - 2 * HOUR, NOW, 0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].what, CaughtUpKind::FocusExpired);
        assert_eq!(found[0].note, "demo by Friday");
        // One that expires later is not.
        ledger.situation.focus.as_mut().unwrap().expires_ms = NOW + HOUR;
        assert!(caught_up("app", &ledger, &[], &[], NOW - 2 * HOUR, NOW, 0).is_empty());
    }

    #[test]
    fn watches_checked_before_the_gap_are_unwatched() {
        let from = NOW - 5 * HOUR;
        let ledger = Ledger {
            checked_at_ms: [
                ("ci".to_string(), from - MIN),
                ("issues".to_string(), from - 2 * DAY),
                // Last answered a month ago: switched off, not kept.
                ("deployments".to_string(), from - 30 * DAY),
                // Answered after the gap began (a later beat).
                ("security_alerts".to_string(), NOW),
            ]
            .into_iter()
            .collect(),
            ..Ledger::default()
        };
        assert_eq!(unwatched(&ledger, from), ["ci", "issues"]);
        let found = caught_up("app", &ledger, &[], &[], from, NOW, 0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].what, CaughtUpKind::Unwatched);
        assert_eq!(found[0].note, "ci, issues");
        assert_eq!(found[0].due_ms, from);
    }

    #[test]
    fn the_gap_holding_a_time_is_found() {
        let gaps = [
            RuntimeGap {
                id: 1,
                from_ms: 10,
                to_ms: 20,
                clean: true,
                interrupted: Vec::new(),
                caught_up: Vec::new(),
            },
            RuntimeGap {
                id: 2,
                from_ms: 40,
                to_ms: 50,
                clean: false,
                interrupted: Vec::new(),
                caught_up: Vec::new(),
            },
        ];
        assert_eq!(gap_holding(&gaps, 45).map(|g| g.id), Some(2));
        assert_eq!(gap_holding(&gaps, 10).map(|g| g.id), Some(1));
        assert_eq!(gap_holding(&gaps, 30), None);
    }
}

#[test]
fn a_routine_due_while_closed_says_so() {
    /// 2026-12-01 00:00 UTC, a Tuesday.
    const TUE: u64 = 1_796_083_200_000;
    let gaps = [RuntimeGap {
        id: 1,
        from_ms: TUE,
        to_ms: TUE + 12 * HOUR,
        clean: true,
        interrupted: Vec::new(),
        caught_up: Vec::new(),
    }];
    assert_eq!(
        late_routine_line(TUE + 9 * HOUR, &gaps, 3600).as_deref(),
        Some("(due at Tue 2026-12-01 10:00; raum was closed then)")
    );
    // Due while raum was running: nothing to add.
    assert_eq!(late_routine_line(TUE + 13 * HOUR, &gaps, 0), None);
}
