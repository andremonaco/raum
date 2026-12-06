use std::path::Path;

use rusqlite::Connection;

use super::*;
use crate::doppel::model::Ledger;
use crate::doppel::runtime::{KEY_ALIVE, KEY_QUIT};
use crate::doppel::store::{DB_FILE, MIGRATIONS};

const NOW: u64 = 1_796_000_000_000;
const HOUR: u64 = 60 * 60 * 1000;

fn raw(dir: &Path) -> Connection {
    Connection::open(dir.join(DB_FILE)).unwrap()
}

fn gap(from: u64, to: u64) -> RuntimeGap {
    RuntimeGap {
        id: 0,
        from_ms: from,
        to_ms: to,
        clean: true,
        interrupted: Vec::new(),
        caught_up: Vec::new(),
    }
}

#[test]
fn runtime_values_are_written_read_and_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    assert_eq!(store.runtime_get(KEY_ALIVE), None);
    assert_eq!(store.runtime_ms(KEY_ALIVE), 0);
    store
        .runtime_set(&[(KEY_ALIVE, Some("12")), (KEY_QUIT, Some("15"))])
        .unwrap();
    assert_eq!(store.runtime_ms(KEY_ALIVE), 12);
    assert_eq!(store.runtime_ms(KEY_QUIT), 15);
    store
        .runtime_set(&[(KEY_ALIVE, Some("20")), (KEY_QUIT, None)])
        .unwrap();
    assert_eq!(store.runtime_ms(KEY_ALIVE), 20);
    assert_eq!(store.runtime_get(KEY_QUIT), None);
    // Not a number reads as nothing recorded.
    store.runtime_set(&[(KEY_ALIVE, Some("soon"))]).unwrap();
    assert_eq!(store.runtime_ms(KEY_ALIVE), 0);
}

#[test]
fn gaps_are_kept_newest_and_read_by_overlap() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let first = store
        .record_gap(&gap(NOW - 10 * HOUR, NOW - 8 * HOUR))
        .unwrap();
    store.record_gap(&gap(NOW - 3 * HOUR, NOW - HOUR)).unwrap();
    // Overlapping the window at either end counts; one wholly before it
    // does not.
    let read = store.gaps_between(NOW - 2 * HOUR, NOW);
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].from_ms, NOW - 3 * HOUR);
    assert!(read[0].id > first);
    assert_eq!(store.gaps_between(NOW - 9 * HOUR, NOW).len(), 2);
    assert!(store.gaps_between(NOW - 30 * 60 * 1000, NOW).is_empty());
    // An update replaces the record.
    let mut caught = read[0].clone();
    caught.clean = false;
    store.update_gap(caught.id, &caught).unwrap();
    assert_eq!(store.gaps_between(NOW - 2 * HOUR, NOW), [caught]);
    // A row that does not parse is skipped.
    raw(dir.path())
        .execute(
            "INSERT INTO runtime_gaps (from_ms, to_ms, clean, body) VALUES (?1, ?2, 1, '{no')",
            [
                i64::try_from(NOW - HOUR).unwrap(),
                i64::try_from(NOW).unwrap(),
            ],
        )
        .unwrap();
    assert_eq!(store.gaps_between(NOW - 2 * HOUR, NOW).len(), 1);
}

#[test]
fn at_most_a_hundred_gaps_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    for n in 0..(MAX_GAPS as u64 + 5) {
        store
            .record_gap(&gap(n * 2 * HOUR, n * 2 * HOUR + HOUR))
            .unwrap();
    }
    let all = store.gaps_between(0, u64::MAX / 2);
    assert_eq!(all.len(), MAX_GAPS);
    // The oldest went first.
    assert_eq!(all[0].from_ms, 5 * 2 * HOUR);
}

#[test]
fn runtime_rows_are_not_project_data() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    store.runtime_set(&[(KEY_QUIT, Some("5"))]).unwrap();
    store.record_gap(&gap(NOW - HOUR, NOW)).unwrap();
    store.save_ledger("p", &Ledger::default()).unwrap();
    store.forget("p");
    assert_eq!(store.runtime_ms(KEY_QUIT), 5);
    assert_eq!(store.gaps_between(0, NOW).len(), 1);
}

#[test]
fn old_databases_load_and_gain_the_runtime_tables() {
    // Every earlier version, the log tables' 8 among them.
    for version in 1..MIGRATIONS.len() {
        let dir = tempfile::tempdir().unwrap();
        {
            let conn = raw(dir.path());
            for sql in &MIGRATIONS[..version] {
                conn.execute_batch(sql).unwrap();
            }
            conn.pragma_update(None, "user_version", i64::try_from(version).unwrap())
                .unwrap();
            conn.execute(
                "INSERT INTO ledger (project, body) VALUES ('a', ?1)",
                [serde_json::to_string(&Ledger {
                    last_beat_ms: 7,
                    ..Ledger::default()
                })
                .unwrap()],
            )
            .unwrap();
        }
        let store = DoppelStore::new(dir.path());
        assert_eq!(store.load_ledger("a").last_beat_ms, 7, "{version}");
        store.runtime_set(&[(KEY_ALIVE, Some("9"))]).unwrap();
        assert_eq!(store.runtime_ms(KEY_ALIVE), 9, "{version}");
        store.record_gap(&gap(NOW - HOUR, NOW)).unwrap();
        assert_eq!(store.gaps_between(0, NOW).len(), 1, "{version}");
        let conn = raw(dir.path());
        let applied: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(applied, i64::try_from(MIGRATIONS.len()).unwrap());
        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' \
                 AND name IN ('runtime_state', 'runtime_gaps', 'log_windows', 'episodes')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 4, "{version}");
    }
}
