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
