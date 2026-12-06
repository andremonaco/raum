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
