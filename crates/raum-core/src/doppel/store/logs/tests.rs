use std::path::Path;

use rusqlite::Connection;

use super::*;
use crate::doppel::logs::Explained;
use crate::doppel::model::Ledger;
use crate::doppel::store::{DB_FILE, MIGRATIONS};

const NOW: u64 = 1_796_000_000_000;
const HOUR: u64 = 60 * 60 * 1000;
const DAY: u64 = 24 * HOUR;

fn raw(dir: &Path) -> Connection {
    Connection::open(dir.join(DB_FILE)).unwrap()
}

fn window(start: u64, errors: u32) -> LogWindow {
    LogWindow {
        start_ms: start,
        end_ms: start + HOUR,
        lines_read: 400,
        error_lines: errors,
        gap: (errors == 0).then(|| "fly keeps only recent lines".to_string()),
        sigs: vec![("ab12cd34".to_string(), errors)],
        ..LogWindow::default()
    }
}

fn signature(id: &str, last_seen: u64) -> SignatureState {
    SignatureState {
        id: id.into(),
        first_seen_ms: last_seen - HOUR,
        last_seen_ms: last_seen,
        class: Some("TypeError".into()),
        location: Some("src/api/user.ts:88".into()),
        samples: vec!["TypeError: cannot read 'id' of <str>".into()],
        explained: Some(Explained {
            what: "the user endpoint reads a missing field".into(),
            place: None,
            kind: "bug".into(),
            at_ms: last_seen,
        }),
        ..SignatureState::default()
    }
}

#[test]
fn log_windows_and_signatures_load_trim_and_move_with_a_readded_project() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    // Nine days of hourly windows: only the last eight days stay.
    store
        .append_log_window("old", "t1", &window(NOW - 9 * DAY, 3))
        .unwrap();
    store
        .upsert_log_signatures(
            "old",
            "t1",
            &[
                signature("gone", NOW - 31 * DAY),
                signature("ab12cd34", NOW - DAY),
            ],
        )
        .unwrap();
    store
        .append_log_window("old", "t1", &window(NOW - 2 * HOUR, 5))
        .unwrap();
    store
        .append_log_window("old", "t2", &window(NOW - HOUR, 0))
        .unwrap();
    let kept = store.log_windows("old", "t1", 0);
    assert_eq!(kept, [window(NOW - 2 * HOUR, 5)]);
    assert_eq!(store.log_windows("old", "t1", NOW).len(), 0);
    assert_eq!(store.log_windows("old", "t2", 0), [window(NOW - HOUR, 0)]);
    // The signature unseen for a month was trimmed; the other reads back.
    let sigs = store.log_signatures("old", "t1");
    assert_eq!(sigs, [signature("ab12cd34", NOW - DAY)]);
    // An update replaces it.
    let mut seen = signature("ab12cd34", NOW);
    seen.samples.clear();
    store
        .upsert_log_signatures("old", "t1", std::slice::from_ref(&seen))
        .unwrap();
    assert_eq!(store.log_signatures("old", "t1"), [seen.clone()]);
    // A window that does not parse is skipped, not an error.
    raw(dir.path())
        .execute(
            "INSERT INTO log_windows VALUES ('old', 't1', 1, ?1, 0, 0, '{not json')",
            [i64::try_from(NOW).unwrap()],
        )
        .unwrap();
    assert_eq!(store.log_windows("old", "t1", 0).len(), 1);

    // Removed and re-added under a new slug: its windows and signatures
    // move with it.
    store.save_ledger("old", &Ledger::default()).unwrap();
    store
        .note_removed("old", Path::new("/work/app"), NOW)
        .unwrap();
    let adopted = store
        .adopt_removed(Path::new("/work/app"), "new", &[])
        .unwrap();
    assert_eq!(adopted.as_deref(), Some("old"));
    assert!(store.log_windows("old", "t1", 0).is_empty());
    assert_eq!(store.log_windows("new", "t2", 0), [window(NOW - HOUR, 0)]);
    assert_eq!(store.log_signatures("new", "t1"), [seen]);
    // Forgetting a project clears them.
    store.forget("new");
    assert!(store.log_windows("new", "t2", 0).is_empty());
    assert!(store.log_signatures("new", "t1").is_empty());
}

#[test]
fn an_old_database_upgrades_with_the_new_tables() {
    // 7 is the episodes table (the main line's); the log tables are 8.
    for version in [5, 6, 7] {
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
        store.append_log_window("a", "t1", &window(NOW, 2)).unwrap();
        assert_eq!(store.log_windows("a", "t1", 0).len(), 1, "{version}");
        let applied: i64 = raw(dir.path())
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(applied, i64::try_from(MIGRATIONS.len()).unwrap());
        // The log tables are migration 8; later ones follow.
        assert!(MIGRATIONS[7].contains("CREATE TABLE log_windows"));
        let tables: i64 = raw(dir.path())
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' \
                 AND name IN ('episodes', 'log_windows', 'log_signatures')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tables, 3, "{version}");
    }
}
