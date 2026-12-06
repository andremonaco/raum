use std::path::Path;

use rusqlite::{Connection, params};

use super::*;
use crate::doppel::duty::{Actor, Anchor, DutyState, Evidence, EvidenceSource, MAX_EVIDENCE};
use crate::doppel::origin::Origin;
use crate::doppel::store::DB_FILE;

const NOW: u64 = 1_796_000_000_000;
const DAY: u64 = 24 * 60 * 60 * 1000;

fn raw(dir: &Path) -> Connection {
    Connection::open(dir.join(DB_FILE)).unwrap()
}

fn new(kind: DutyKind, subject: &str) -> NewDuty {
    NewDuty {
        kind,
        subject: subject.into(),
        title: format!("About {subject}"),
        next_actor: Actor::Developer,
        origin: Origin::ObservedByCode,
        ..NewDuty::default()
    }
}

fn opened(o: Opened) -> Duty {
    match o {
        Opened::New(d) => d,
        other => panic!("expected a new duty, got {other:?}"),
    }
}

fn existing(o: Opened) -> Duty {
    match o {
        Opened::Existing(d) => d,
        other => panic!("expected the existing duty, got {other:?}"),
    }
}

fn close(store: &DoppelStore, id: &str, at: u64) -> Duty {
    store
        .update_duty("p", id, at, |d| {
            d.state = DutyState::Done;
            d.result = Some("No longer reported.".into());
            true
        })
        .unwrap()
        .unwrap()
}

#[test]
fn open_duty_returns_existing_for_live_subject() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let first = opened(
        store
            .open_duty("p", new(DutyKind::Condition, "ci:build"), NOW)
            .unwrap(),
    );
    assert_eq!(first.created_at_ms, NOW);
    assert_eq!(first.step_since_ms, NOW);
    assert_eq!(first.actor_since_ms, NOW);
    assert_eq!(first.origin, Origin::ObservedByCode);
    let again = existing(
        store
            .open_duty("p", new(DutyKind::Condition, "ci:build"), NOW + 5)
            .unwrap(),
    );
    assert_eq!(again, first);
    // The same subject in another project, or of another kind, is its own.
    opened(
        store
            .open_duty("q", new(DutyKind::Condition, "ci:build"), NOW)
            .unwrap(),
    );
    opened(
        store
            .open_duty("p", new(DutyKind::Verify, "ci:build"), NOW)
            .unwrap(),
    );
    assert_eq!(store.duties("p", DutyFilter::All).len(), 2);
}

#[test]
fn live_index_rejects_a_second_live_row() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let d = opened(
        store
            .open_duty("p", new(DutyKind::Condition, "ci:build"), NOW)
            .unwrap(),
    );
    let conn = raw(dir.path());
    let insert = |id: &str, state: &str| {
        conn.execute(
            "INSERT INTO duties (project, id, kind, subject, state, next_actor,
                created_at_ms, updated_at_ms, body)
             VALUES ('p', ?1, 'condition', 'ci:build', ?2, 'developer', 1, 1, '{}')",
            params![id, state],
        )
    };
    assert!(insert("dsecond", "waiting").is_err());
    // A settled row of the same subject is fine beside the live one.
    insert("dold", "done").unwrap();
    // And once the live one settles, a new live row may follow.
    close(&store, &d.id, NOW + 1);
    insert("dthird", "blocked").unwrap();
}

#[test]
fn fix_subject_never_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let subject = crate::doppel::duty::fix_subject("a1b2c3", NOW);
    let fix = opened(
        store
            .open_duty("p", new(DutyKind::Fix, &subject), NOW)
            .unwrap(),
    );
    let done = close(&store, &fix.id, NOW + 10);
    let again = existing(
        store
            .open_duty("p", new(DutyKind::Fix, &subject), NOW + 20)
            .unwrap(),
    );
    assert_eq!(again, done);
    assert_eq!(store.duties("p", DutyFilter::All).len(), 1);
}

#[test]
fn condition_recurrence_is_a_new_row_that_follows() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let first = opened(
        store
            .open_duty("p", new(DutyKind::Condition, "ci:build"), NOW)
            .unwrap(),
    );
    assert_eq!(first.follows, None);
    close(&store, &first.id, NOW + 10);
    let second = opened(
        store
            .open_duty("p", new(DutyKind::Condition, "ci:build"), NOW + 20)
            .unwrap(),
    );
    assert_ne!(second.id, first.id);
    assert_eq!(second.follows.as_deref(), Some(first.id.as_str()));
    close(&store, &second.id, NOW + 30);
    let third = opened(
        store
            .open_duty("p", new(DutyKind::Condition, "ci:build"), NOW + 40)
            .unwrap(),
    );
    assert_eq!(third.follows.as_deref(), Some(second.id.as_str()));
}

#[test]
fn recurring_kind_follows_previous_row() {
    // Every kind that recurs behaves the same; the others never do.
    for kind in DutyKind::ALL {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let first = opened(store.open_duty("p", new(kind, "s:1"), NOW).unwrap());
        close(&store, &first.id, NOW + 10);
        let again = store.open_duty("p", new(kind, "s:1"), NOW + 20).unwrap();
        if kind.recurs() {
            assert_eq!(opened(again).follows, Some(first.id.clone()), "{kind:?}");
        } else if kind == DutyKind::Verify {
            // A check at a revision is owed again, but it does not recur.
            assert_eq!(opened(again).follows, None, "{kind:?}");
        } else {
            assert_eq!(existing(again).id, first.id, "{kind:?}");
        }
    }
}

#[test]
fn open_refuses_past_live_cap() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    for i in 0..MAX_LIVE_PER_KIND {
        opened(
            store
                .open_duty("p", new(DutyKind::Condition, &format!("ci:{i}")), NOW)
                .unwrap(),
        );
    }
    assert!(matches!(
        store
            .open_duty("p", new(DutyKind::Condition, "ci:one-more"), NOW)
            .unwrap(),
        Opened::Refused(_)
    ));
    // Other kinds have their own cap, and a settled row is not counted.
    opened(
        store
            .open_duty("p", new(DutyKind::Verify, "verify:x"), NOW)
            .unwrap(),
    );
    let mut settled = new(DutyKind::Condition, "ci:settled");
    settled.state = DutyState::Done;
    let row = opened(store.open_duty("p", settled, NOW).unwrap());
    assert_eq!(row.closed_at_ms, Some(NOW));
}

#[test]
fn open_refuses_unknown_kind() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    assert!(matches!(
        store
            .open_duty("p", new(DutyKind::Other, "x"), NOW)
            .unwrap(),
        Opened::Refused(_)
    ));
    assert!(matches!(
        store
            .open_duty("p", new(DutyKind::Condition, " "), NOW)
            .unwrap(),
        Opened::Refused(_)
    ));
    assert!(store.duties("p", DutyFilter::All).is_empty());
}

#[test]
fn update_duty_rewrites_index_columns_and_closed_at() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let d = opened(
        store
            .open_duty("p", new(DutyKind::Verify, "verify:/w@a#e2e"), NOW)
            .unwrap(),
    );
    let columns = |id: &str| -> (String, String, Option<i64>, Option<i64>, i64) {
        raw(dir.path())
            .query_row(
                "SELECT state, next_actor, due_ms, retry_at_ms, updated_at_ms FROM duties
                 WHERE project = 'p' AND id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap()
    };
    // Nothing changed: nothing written.
    let same = store
        .update_duty("p", &d.id, NOW + 1, |_| false)
        .unwrap()
        .unwrap();
    assert_eq!(same, d);
    assert_eq!(columns(&d.id).4, NOW as i64);

    let waiting = store
        .update_duty("p", &d.id, NOW + 2, |d| {
            d.state = DutyState::Waiting;
            d.next_actor = Actor::Outside;
            d.due_ms = Some(NOW + DAY);
            d.retry_at_ms = Some(NOW + 100);
            // What identifies it cannot be changed.
            d.subject = "verify:elsewhere".into();
            d.kind = DutyKind::Fix;
            true
        })
        .unwrap()
        .unwrap();
    assert_eq!(waiting.subject, d.subject);
    assert_eq!(waiting.kind, DutyKind::Verify);
    assert_eq!(waiting.closed_at_ms, None);
    assert_eq!(
        columns(&d.id),
        (
            "waiting".to_string(),
            "outside".to_string(),
            Some((NOW + DAY) as i64),
            Some((NOW + 100) as i64),
            (NOW + 2) as i64
        )
    );

    let done = close(&store, &d.id, NOW + 3);
    assert_eq!(done.closed_at_ms, Some(NOW + 3));
    assert_eq!(columns(&d.id).0, "done");
    assert_eq!(store.duties("p", DutyFilter::All), vec![done.clone()]);
    // Settling again keeps when it was first settled.
    let still = store
        .update_duty("p", &d.id, NOW + 4, |d| {
            d.result = Some("Settled.".into());
            true
        })
        .unwrap()
        .unwrap();
    assert_eq!(still.closed_at_ms, Some(NOW + 3));
    // Missing: None.
    assert_eq!(
        store.update_duty("p", "dnothere", NOW, |_| true).unwrap(),
        None
    );
}

#[test]
fn actor_since_set_on_actor_change() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let d = opened(
        store
            .open_duty("p", new(DutyKind::Fix, "fix:a@1"), NOW)
            .unwrap(),
    );
    let same_actor = store
        .update_duty("p", &d.id, NOW + 10, |d| {
            d.step = "review".into();
            true
        })
        .unwrap()
        .unwrap();
    assert_eq!(same_actor.actor_since_ms, NOW);
    assert_eq!(same_actor.step_since_ms, NOW + 10);
    let handed = store
        .update_duty("p", &d.id, NOW + 20, |d| {
            d.next_actor = Actor::Agent;
            true
        })
        .unwrap()
        .unwrap();
    assert_eq!(handed.actor_since_ms, NOW + 20);
    assert_eq!(handed.step_since_ms, NOW + 10);
}

#[test]
fn update_never_rewrites_unknown_kind() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    // Make sure the table exists, then write a row as a newer raum would.
    assert!(store.duties("p", DutyFilter::All).is_empty());
    let body = r#"{"id":"dnew","kind":"not_yet_known","subject":"later:a@b","state":"waiting","nextActor":"developer","shiny":true}"#;
    raw(dir.path())
        .execute(
            "INSERT INTO duties (project, id, kind, subject, state, next_actor,
                created_at_ms, updated_at_ms, body)
             VALUES ('p', 'dnew', 'not_yet_known', 'later:a@b', 'waiting', 'developer', 1, 1, ?1)",
            [body],
        )
        .unwrap();
    let read = store.duties("p", DutyFilter::Live);
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].kind, DutyKind::Other);
    let mut called = false;
    let out = store
        .update_duty("p", "dnew", NOW, |d| {
            called = true;
            d.state = DutyState::Done;
            true
        })
        .unwrap();
    assert_eq!(out, None);
    assert!(!called);
    let stored: String = raw(dir.path())
        .query_row("SELECT body FROM duties WHERE id = 'dnew'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(stored, body);
}

#[test]
fn unreadable_rows_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let good = opened(
        store
            .open_duty("p", new(DutyKind::Condition, "ci:build"), NOW)
            .unwrap(),
    );
    raw(dir.path())
        .execute(
            "INSERT INTO duties (project, id, kind, subject, state, next_actor,
                created_at_ms, updated_at_ms, body)
             VALUES ('p', 'dbad', 'condition', 'ci:other', 'open', 'developer', 1, 1, '{\"id\":')",
            [],
        )
        .unwrap();
    assert_eq!(store.duties("p", DutyFilter::All), vec![good]);
    assert_eq!(store.update_duty("p", "dbad", NOW, |_| true).unwrap(), None);
    // The unreadable live row still holds its subject.
    assert!(matches!(
        store
            .open_duty("p", new(DutyKind::Condition, "ci:other"), NOW)
            .unwrap(),
        Opened::Refused(_)
    ));
}

#[test]
fn closed_duties_pruned_after_keep() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let old = opened(
        store
            .open_duty("p", new(DutyKind::Fix, "fix:old@1"), NOW)
            .unwrap(),
    );
    close(&store, &old.id, NOW);
    let live = opened(
        store
            .open_duty("p", new(DutyKind::Fix, "fix:live@1"), NOW)
            .unwrap(),
    );
    let elsewhere = opened(
        store
            .open_duty("q", new(DutyKind::Fix, "fix:old@1"), NOW)
            .unwrap(),
    );
    close(&store, &elsewhere.id, NOW);
    // Just inside the keep: still there.
    opened(
        store
            .open_duty("p", new(DutyKind::Fix, "fix:a@2"), NOW + DUTY_KEEP_MS)
            .unwrap(),
    );
    assert_eq!(store.duties("p", DutyFilter::All).len(), 3);
    // Past it: the settled one goes, the live one stays, other projects are
    // left alone.
    opened(
        store
            .open_duty("p", new(DutyKind::Fix, "fix:b@3"), NOW + DUTY_KEEP_MS + 1)
            .unwrap(),
    );
    let ids: Vec<String> = store
        .duties("p", DutyFilter::All)
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert!(!ids.contains(&old.id));
    assert!(ids.contains(&live.id));
    assert_eq!(store.duties("q", DutyFilter::All).len(), 1);
}

#[test]
fn filters_read_what_they_say() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let a = opened(
        store
            .open_duty("p", new(DutyKind::Fix, "fix:a@1"), NOW)
            .unwrap(),
    );
    let b = opened(
        store
            .open_duty("p", new(DutyKind::Fix, "fix:b@1"), NOW + 1)
            .unwrap(),
    );
    let b = close(&store, &b.id, NOW + 50);
    let ids =
        |f: DutyFilter| -> Vec<String> { store.duties("p", f).into_iter().map(|d| d.id).collect() };
    assert_eq!(ids(DutyFilter::All), vec![a.id.clone(), b.id.clone()]);
    assert_eq!(ids(DutyFilter::Live), vec![a.id.clone()]);
    assert_eq!(ids(DutyFilter::TouchedSince(NOW + 10)), vec![b.id.clone()]);
    assert_eq!(ids(DutyFilter::ClosedSince(NOW + 50)), vec![b.id.clone()]);
    assert!(ids(DutyFilter::ClosedSince(NOW + 51)).is_empty());
}

#[test]
fn evidence_is_trimmed_on_write() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let mut n = new(DutyKind::Condition, "ci:build");
    n.anchor = Anchor {
        keys: vec!["ci:build".into()],
        ..Anchor::default()
    };
    n.evidence = vec![Evidence {
        source: EvidenceSource::Watch,
        text: "first".into(),
        ..Evidence::default()
    }];
    let d = opened(store.open_duty("p", n, NOW).unwrap());
    let d = store
        .update_duty("p", &d.id, NOW + 1, |d| {
            for i in 0..30 {
                d.evidence.push(Evidence {
                    source: EvidenceSource::Watch,
                    at_ms: i,
                    text: format!("seen {i}"),
                    ..Evidence::default()
                });
            }
            true
        })
        .unwrap()
        .unwrap();
    assert_eq!(d.evidence.len(), MAX_EVIDENCE);
    assert_eq!(d.evidence[0].text, "first");
    assert_eq!(d.evidence.last().unwrap().text, "seen 29");
    assert_eq!(store.duties("p", DutyFilter::All)[0], d);
}
