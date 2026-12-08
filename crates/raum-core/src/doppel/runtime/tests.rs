use super::*;

const NOW: u64 = 1_796_000_000_000;
const MIN: u64 = 60 * 1000;
const HOUR: u64 = 60 * MIN;

#[test]
fn closed_gap_is_none_before_anything_was_recorded() {
    assert_eq!(closed_gap(0, NOW), None);
}

#[test]
fn the_gap_starts_at_the_last_alive_mark() {
    let alive = NOW - 3 * HOUR;
    assert_eq!(closed_gap(alive, NOW), Some((alive, NOW)));
}

#[test]
fn short_restarts_are_not_gaps() {
    assert_eq!(closed_gap(NOW - 9 * MIN, NOW), None);
    // Exactly the threshold counts.
    let alive = NOW - MIN_GAP_MS;
    assert_eq!(closed_gap(alive, NOW), Some((alive, NOW)));
    // A clock that went backwards is no gap.
    assert_eq!(closed_gap(NOW + HOUR, NOW), None);
}

#[test]
fn a_gap_stored_with_what_was_caught_up_on_still_reads() {
    let old = r#"{"id":0,"fromMs":1,"toMs":2,"clean":false,
        "interrupted":[{"project":"app","kind":"researching"}],
        "caughtUp":[{"project":"app","what":"duty","dueMs":1,"note":"x"}]}"#;
    let gap: RuntimeGap = serde_json::from_str(old).unwrap();
    assert_eq!((gap.from_ms, gap.to_ms), (1, 2));
}
