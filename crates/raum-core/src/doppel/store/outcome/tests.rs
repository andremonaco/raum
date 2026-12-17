use std::path::Path;

use rusqlite::Connection;

use super::*;
use crate::doppel::outcome::testkit::{
    BOT_HEAD, FIXED_HEAD, HOUR, NOW, OFFSET, auto, ci_green, ci_running, files, friday,
    new_outcome, observe, pr,
};
use crate::doppel::outcome::{Control, OutcomeState, control, reconcile};
use crate::doppel::store::{DB_FILE, MIGRATIONS, data_tables, project_tables};

fn raw(dir: &Path) -> Connection {
    Connection::open(dir.join(DB_FILE)).unwrap()
}

fn count(conn: &Connection, table: &str, project: &str) -> i64 {
    conn.query_row(
        &format!("SELECT COUNT(*) FROM {table} WHERE project = ?1"),
        [project],
        |r| r.get(0),
    )
    .unwrap()
}

fn new_one(store: &DoppelStore, seq: Option<u64>) -> Outcome {
    match store
        .accept_outcome("raum", &new_outcome(seq), NOW)
        .unwrap()
    {
        Accepted::New(o) => *o,
        other => panic!("{other:?}"),
    }
}

/// Reconcile `id` in the store against what was read: the observation is
/// applied to the record as it stands when written.
fn read_into(
    store: &DoppelStore,
    id: &str,
    at: u64,
    head: &str,
    version: &str,
    green: bool,
) -> Outcome {
    let ci = if green {
        ci_green(head)
    } else {
        ci_running(head)
    };
    let current = store.outcome("raum", id).unwrap();
    let obs = observe(
        &current,
        at,
        &pr(41, head, "0.2.2"),
        files(head, version),
        ci,
    );
    match store
        .update_outcome("raum", id, at, |o| {
            let r = reconcile(o, &obs, auto());
            *o = r.outcome;
            r.changed
        })
        .unwrap()
    {
        Updated::Changed(o) | Updated::Unchanged(o) => *o,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_migration_is_registered_and_runs_again_harmlessly() {
    assert!(MIGRATIONS.contains(&MIGRATION));
    for table in TABLES {
        assert!(
            project_tables().any(|t| t == table),
            "{table} is not forgotten"
        );
        assert!(data_tables().any(|t| t == table), "{table} is not adopted");
    }
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    new_one(&store, Some(7));
    raw(dir.path()).execute_batch(MIGRATION).unwrap();
    assert_eq!(store.outcomes("raum", OutcomeFilter::All).len(), 1);
}

#[test]
fn the_same_order_never_opens_a_second_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let first = new_one(&store, Some(7));
    assert_eq!(first.state, OutcomeState::Accepted);

    // The same message again (a second delivery, a confirmation click).
    let again = store
        .accept_outcome("raum", &new_outcome(Some(7)), NOW + 1)
        .unwrap();
    assert_eq!(again, Accepted::Existing(Box::new(first.clone())));
    // Another message naming the same live result.
    let same = store
        .accept_outcome("raum", &new_outcome(Some(9)), NOW + 2)
        .unwrap();
    assert!(matches!(same, Accepted::Existing(o) if o.id == first.id));
    assert_eq!(store.outcomes("raum", OutcomeFilter::All).len(), 1);

    // At most three live ones.
    for (seq, version) in [(10, "0.4.0"), (11, "0.5.0")] {
        let mut other = new_outcome(Some(seq));
        other.terms.version = version.into();
        assert!(matches!(
            store.accept_outcome("raum", &other, NOW + seq).unwrap(),
            Accepted::New(_)
        ));
    }
    let mut fourth = new_outcome(Some(12));
    fourth.terms.version = "0.6.0".into();
    assert!(matches!(
        store.accept_outcome("raum", &fourth, NOW + 12).unwrap(),
        Accepted::Refused(_)
    ));
    assert_eq!(store.outcomes("raum", OutcomeFilter::Live).len(), 3);
}

#[test]
fn fridays_deadline_and_the_evidence_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let id = {
        let store = DoppelStore::new(dir.path());
        let o = new_one(&store, Some(7));
        read_into(&store, &o.id, NOW, BOT_HEAD, "0.2.2", false);
        o.id
    };
    let restarted = DoppelStore::new(dir.path());
    let o = restarted.outcome("raum", &id).unwrap();
    assert_eq!(o.due, Some(friday()));
    assert_eq!(o.candidate.as_ref().map(|c| c.number), Some(41));
    assert_eq!(
        restarted.outcome_check_rows("raum", &id).len(),
        o.checks.len()
    );
    assert_eq!(restarted.outcome_evidence("raum", &id, 100).len(), 5);
    assert_eq!(restarted.outcomes_due("raum", NOW), vec![o.clone()]);
    assert!(restarted.outcomes_due("raum", NOW - 1).is_empty());
}

#[test]
fn evidence_is_appended_only_when_it_changed() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let o = new_one(&store, Some(7));
    read_into(&store, &o.id, NOW, BOT_HEAD, "0.2.2", false);
    let first = store.outcome_evidence("raum", &o.id, 100).len();
    // The same read later: newer timestamps, nothing new to keep.
    read_into(&store, &o.id, NOW + HOUR, BOT_HEAD, "0.2.2", false);
    assert_eq!(store.outcome_evidence("raum", &o.id, 100).len(), first);
    // A new head changes every check read at it.
    let o = read_into(&store, &o.id, NOW + 2 * HOUR, FIXED_HEAD, "0.3.0", true);
    assert_eq!(o.state, OutcomeState::Verified);
    let newest = store.outcome_evidence("raum", &o.id, 100);
    assert_eq!(newest.len(), first + 5);
    assert_eq!(newest[0].evidence.revision.as_deref(), Some(FIXED_HEAD));
}

#[test]
fn an_ended_outcome_takes_no_change_and_frees_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let o = new_one(&store, Some(7));
    let cancelled = store
        .update_outcome("raum", &o.id, NOW + 1, |o| {
            *o = control(o, &Control::Cancel, NOW + 1, OFFSET)
                .unwrap()
                .outcome;
            true
        })
        .unwrap();
    let Updated::Changed(c) = cancelled else {
        panic!("cancelled");
    };
    assert_eq!(c.state, OutcomeState::Cancelled);
    assert_eq!(c.closed_at_ms, Some(NOW + 1));
    let touched = store
        .update_outcome("raum", &o.id, NOW + 2, |o| {
            o.state = OutcomeState::Active;
            true
        })
        .unwrap();
    assert!(matches!(touched, Updated::Unchanged(o) if o.state == OutcomeState::Cancelled));
    assert!(store.outcomes("raum", OutcomeFilter::Live).is_empty());
    assert_eq!(
        store
            .outcomes("raum", OutcomeFilter::LiveOrUpdatedSince(NOW + 1))
            .len(),
        1
    );
    assert!(
        store
            .outcomes("raum", OutcomeFilter::LiveOrUpdatedSince(NOW + 2))
            .is_empty()
    );
    // The same result may be delegated again by a new message.
    assert!(matches!(
        store
            .accept_outcome("raum", &new_outcome(Some(8)), NOW + 3)
            .unwrap(),
        Accepted::New(_)
    ));
    assert_eq!(
        store
            .update_outcome("raum", "o9999999999", NOW, |_| true)
            .unwrap(),
        Updated::Missing
    );
}

#[test]
fn ids_kinds_sources_and_revisions_are_kept_and_targets_stay_unique() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let a = new_one(&store, Some(7));
    let mut other = new_outcome(Some(8));
    other.terms.version = "0.4.0".into();
    let Accepted::New(b) = store.accept_outcome("raum", &other, NOW + 1).unwrap() else {
        panic!("a second result");
    };
    let written = store
        .update_outcome("raum", &a.id, NOW + 2, |o| {
            o.id = "o0000000000".into();
            o.source.said = "rewritten".into();
            o.revision = 0;
            o.paused_from = Some(OutcomeState::Active);
            true
        })
        .unwrap();
    let Updated::Changed(w) = written else {
        panic!("changed");
    };
    assert_eq!((w.id.as_str(), w.revision), (a.id.as_str(), 1));
    assert_eq!(w.source, a.source);
    // Amending to a version another live outcome has is refused.
    let clash = store
        .update_outcome("raum", &a.id, NOW + 3, |o| {
            o.terms.version = b.terms.version.clone();
            true
        })
        .unwrap();
    assert_eq!(clash, Updated::Conflict);
}

#[test]
fn forgetting_a_project_clears_its_outcomes() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let o = new_one(&store, Some(7));
    read_into(&store, &o.id, NOW, BOT_HEAD, "0.2.2", false);
    store.forget("raum");
    let conn = raw(dir.path());
    for table in TABLES {
        assert_eq!(count(&conn, table, "raum"), 0, "{table}");
    }
    assert!(store.outcomes("raum", OutcomeFilter::All).is_empty());
}
