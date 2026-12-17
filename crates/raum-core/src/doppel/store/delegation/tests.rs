use std::fs;
use std::path::Path;
use std::sync::Barrier;

use rusqlite::{Connection, params};

use super::*;
use crate::doppel::duty::{Duty, DutyKind, NewDuty, Opened};
use crate::doppel::effects::{Effect, EffectState, Lean, MessageEffect};
use crate::doppel::model::{
    DoppelItem, Ledger, MessageScope, RunRecord, ThreadMessage, ThreadRole,
};
use crate::doppel::store::{
    DB_FILE, DutyFilter, LedgerRows, MIGRATIONS, SCHEMA_MARK, TurnWrite, TurnWritten, UPGRADE_AT,
    add_missing_columns, insert_effect, insert_seq, migrate, write_ledger,
};

const NOW: u64 = 1_700_000_000_000;
const SLUG: &str = "p";

fn repo() -> Repository {
    Repository {
        root: "/work/app".into(),
        remote: Some("https://github.com/o/app".into()),
    }
}

fn source(kind: SourceKind, reference: &str, provenance: Provenance) -> SourceRef {
    SourceRef {
        kind,
        reference: reference.into(),
        provenance,
        ..SourceRef::default()
    }
}

fn owner(reference: &str) -> SourceRef {
    source(SourceKind::Click, reference, Provenance::Owner)
}

fn auto(reference: &str) -> SourceRef {
    source(SourceKind::Outcome, reference, Provenance::Automatic)
}

fn outside(reference: &str) -> SourceRef {
    source(SourceKind::Chat, reference, Provenance::Outside)
}

fn ask(key: &AttemptKey, source: SourceRef) -> ReserveRequest {
    ReserveRequest {
        repository: repo(),
        key: key.clone(),
        source,
        explicit_retry: false,
    }
}

fn investigate() -> AttemptKey {
    AttemptKey::new("card:ab12", AttemptAction::Investigate, "rev1")
}

fn reserve(store: &DoppelStore, request: &ReserveRequest, now_ms: u64) -> Reservation {
    store.reserve_attempt(SLUG, request, now_ms).unwrap()
}

fn new_attempt(reservation: Reservation) -> Attempt {
    match reservation {
        Reservation::New(attempt) => *attempt,
        other => panic!("expected a new attempt, got {other:?}"),
    }
}

fn launch(store: &DoppelStore, id: i64, now_ms: u64) -> Attempt {
    match store
        .begin_attempt(SLUG, id, &Evidence::default(), now_ms)
        .unwrap()
    {
        Launch::Go(attempt) => *attempt,
        other => panic!("expected a launch, got {other:?}"),
    }
}

fn settle(store: &DoppelStore, id: i64, settlement: &Settlement, now_ms: u64) -> Settled {
    store.settle_attempt(SLUG, id, settlement, now_ms).unwrap()
}

fn effects(receipts: &[ActionReceipt]) -> Vec<ReceiptEffect> {
    receipts.iter().map(|r| r.effect).collect()
}

/// Every cost the project's receipts record.
fn costs(store: &DoppelStore, slug: &str) -> Vec<u64> {
    store
        .receipts_since(slug, 0)
        .into_iter()
        .filter_map(|r| r.cost_micros)
        .collect()
}

fn launches(store: &DoppelStore, slug: &str) -> usize {
    store
        .receipts_since(slug, 0)
        .iter()
        .filter(|r| r.effect == ReceiptEffect::Launched)
        .count()
}

fn raw(dir: &Path) -> Connection {
    Connection::open(dir.join(DB_FILE)).unwrap()
}

fn count(conn: &Connection, table: &str, slug: &str) -> i64 {
    conn.query_row(
        &format!("SELECT COUNT(*) FROM {table} WHERE project = ?1"),
        [slug],
        |r| r.get(0),
    )
    .unwrap()
}

fn has_table(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |r| r.get(0),
    )
    .unwrap()
}

fn schema(conn: &Connection) -> (i64, i32) {
    (
        conn.query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap(),
        conn.query_row("PRAGMA application_id", [], |r| r.get(0))
            .unwrap(),
    )
}

fn quarantined(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with("doppel.db.bad-"))
        .collect()
}

// ---- sharing ---------------------------------------------------------------

#[test]
fn every_source_shares_one_attempt_and_its_result() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let key = investigate();
    let id = new_attempt(reserve(&store, &ask(&key, owner("owner:card:ab12")), NOW)).id;

    // Another source joins; the same one asking again links nothing new.
    let joined = reserve(&store, &ask(&key, auto("auto:card:ab12")), NOW + 1);
    assert!(
        matches!(&joined, Reservation::Joined { attempt, linked: true } if attempt.id == id),
        "{joined:?}"
    );
    let again = reserve(&store, &ask(&key, auto("auto:card:ab12")), NOW + 2);
    assert!(
        matches!(&again, Reservation::Joined { linked: false, .. }),
        "{again:?}"
    );
    assert_eq!(store.attempt_sources(SLUG, id).len(), 2);

    let running = launch(&store, id, NOW + 3);
    assert_eq!(running.state, AttemptState::Running);
    assert_eq!(running.launched_by, Some(DecisionMode::Owner));
    let done = Settlement::new(AttemptState::Verified, DecisionMode::Owner).cost(Some(25_000));
    assert!(matches!(
        settle(&store, id, &done, NOW + 4),
        Settled::Now(_)
    ));

    // Later sources at the same revision read that result: nothing starts.
    for later in [auto("outcome:7#ci"), outside("chat:outside:3")] {
        match reserve(&store, &ask(&key, later), NOW + 10) {
            Reservation::Joined { attempt, .. } => {
                assert_eq!(attempt.id, id);
                assert_eq!(attempt.state, AttemptState::Verified);
            }
            other => panic!("expected the verified attempt, got {other:?}"),
        }
    }
    // A new revision is new work.
    let next = AttemptKey::new("card:ab12", AttemptAction::Investigate, "rev2");
    let fresh = new_attempt(reserve(
        &store,
        &ask(&next, auto("auto:card:ab12")),
        NOW + 11,
    ));
    assert_eq!(fresh.generation, 1);

    // One start, one cost.
    assert_eq!(
        effects(&store.attempt_receipts(SLUG, id)),
        vec![ReceiptEffect::Launched, ReceiptEffect::Verified]
    );
    assert_eq!(costs(&store, SLUG), vec![25_000]);
}

/// Run `f` once per store, all at once.
fn race<T: Send>(stores: &[DoppelStore], f: impl Fn(usize, &DoppelStore) -> T + Sync) -> Vec<T> {
    let barrier = Barrier::new(stores.len());
    std::thread::scope(|s| {
        let handles: Vec<_> = stores
            .iter()
            .enumerate()
            .map(|(i, store)| {
                let (barrier, f) = (&barrier, &f);
                s.spawn(move || {
                    barrier.wait();
                    f(i, store)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    })
}

#[test]
fn simultaneous_claims_make_one_paid_start() {
    let dir = tempfile::tempdir().unwrap();
    // Two handles with a connection each, as two processes would have.
    let first = DoppelStore::new(dir.path());
    let second = DoppelStore::new(dir.path());
    assert!(first.active_attempts(SLUG).is_empty());
    assert!(second.active_attempts(SLUG).is_empty());
    let key = investigate();
    let requests = [
        // A look's escalation, the owner's click, two subscribers.
        ask(
            &key,
            source(SourceKind::Look, "auto:card:ab12", Provenance::Automatic),
        ),
        ask(&key, owner("owner:card:ab12")),
        ask(&key, auto("outcome:1#ci")),
        ask(&key, auto("outcome:2#ci")),
    ];
    let stores = [first.clone(), first.clone(), second.clone(), second];

    let reserved = race(&stores, |i, store| reserve(store, &requests[i], NOW));
    let new: Vec<&Attempt> = reserved
        .iter()
        .filter_map(|r| match r {
            Reservation::New(a) => Some(&**a),
            _ => None,
        })
        .collect();
    assert_eq!(new.len(), 1, "{reserved:?}");
    let id = new[0].id;
    for r in &reserved {
        match r {
            Reservation::New(_) => {}
            Reservation::Joined { attempt, linked } => {
                assert_eq!(attempt.id, id);
                assert!(*linked);
            }
            Reservation::Refused(why) => panic!("refused: {why:?}"),
        }
    }
    assert_eq!(first.attempt_sources(SLUG, id).len(), 4);

    // Everyone tries to launch it, and to settle it with its cost.
    let launched = race(&stores, |_, store| {
        store
            .begin_attempt(SLUG, id, &Evidence::default(), NOW + 1)
            .unwrap()
    });
    assert_eq!(
        launched
            .iter()
            .filter(|l| matches!(l, Launch::Go(_)))
            .count(),
        1,
        "{launched:?}"
    );
    let done = Settlement::new(AttemptState::Verified, DecisionMode::Owner).cost(Some(40_000));
    let settled = race(&stores, |_, store| settle(store, id, &done, NOW + 2));
    assert_eq!(
        settled
            .iter()
            .filter(|s| matches!(s, Settled::Now(_)))
            .count(),
        1,
        "{settled:?}"
    );

    assert_eq!(launches(&first, SLUG), 1);
    assert_eq!(costs(&first, SLUG), vec![40_000]);
    assert_eq!(
        first
            .attempts_of(SLUG, "card:ab12", AttemptAction::Investigate)
            .len(),
        1
    );
}

// ---- sources ---------------------------------------------------------------

#[test]
fn withdrawing_one_source_leaves_work_others_still_ask_for() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let key = AttemptKey::new("ci:build", AttemptAction::Step, "abc123");
    let id = new_attempt(reserve(&store, &ask(&key, auto("outcome:1#ci")), NOW)).id;
    reserve(&store, &ask(&key, auto("responsibility:ci")), NOW);

    let cancelled = store.cancel_source(SLUG, "outcome:1#ci", NOW + 1).unwrap();
    assert_eq!(cancelled.len(), 1);
    assert!(cancelled[0].carried);
    assert!(!cancelled[0].attempt_cancelled);
    assert_eq!(cancelled[0].attempt.state, AttemptState::Reserved);
    // The other one still launches it, on its own terms.
    assert_eq!(
        launch(&store, id, NOW + 2).launched_by,
        Some(DecisionMode::Automatic)
    );
    // Withdrawn already: nothing more to do.
    assert!(
        store
            .cancel_source(SLUG, "outcome:1#ci", NOW + 3)
            .unwrap()
            .is_empty()
    );

    // Alone, a withdrawn source's reservation is cancelled before it starts.
    let lint = AttemptKey::new("ci:lint", AttemptAction::Step, "abc123");
    let lone = new_attempt(reserve(&store, &ask(&lint, auto("outcome:2#ci")), NOW + 4)).id;
    let cancelled = store.cancel_source(SLUG, "outcome:2#ci", NOW + 5).unwrap();
    assert!(cancelled[0].attempt_cancelled);
    assert!(!cancelled[0].carried);
    assert!(matches!(
        store.begin_attempt(SLUG, lone, &Evidence::default(), NOW + 6).unwrap(),
        Launch::Refused(a) if a.state == AttemptState::Cancelled
    ));
    // A withdrawal is no failure: asking again later starts afresh.
    let again = new_attempt(reserve(&store, &ask(&lint, auto("outcome:3#ci")), NOW + 7));
    assert_eq!(again.generation, 2);

    // A running attempt nothing carries any more is left to finish; what it
    // started is the caller's to stop.
    let probe = AttemptKey::new("deploy:prod", AttemptAction::Probe, "");
    let running = new_attempt(reserve(&store, &ask(&probe, auto("outcome:4#deploy")), NOW)).id;
    launch(&store, running, NOW + 1);
    let cancelled = store
        .cancel_source(SLUG, "outcome:4#deploy", NOW + 2)
        .unwrap();
    assert!(!cancelled[0].carried);
    assert!(!cancelled[0].attempt_cancelled);
    assert_eq!(cancelled[0].attempt.state, AttemptState::Running);
    assert_eq!(launches(&store, SLUG), 2);
}

#[test]
fn a_source_from_outside_text_never_starts_or_carries_work() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let key = investigate();
    assert_eq!(
        reserve(&store, &ask(&key, outside("chat:outside:9")), NOW),
        Reservation::Refused(ClaimRefusal::OutsideSource)
    );
    assert!(
        store
            .attempts_of(SLUG, "card:ab12", AttemptAction::Investigate)
            .is_empty()
    );

    // It may follow work a permitted source started…
    let id = new_attempt(reserve(&store, &ask(&key, auto("auto:card:ab12")), NOW + 1)).id;
    assert!(matches!(
        reserve(&store, &ask(&key, outside("chat:outside:9")), NOW + 2),
        Reservation::Joined { linked: true, .. }
    ));
    // …but carries none of it.
    let cancelled = store
        .cancel_source(SLUG, "auto:card:ab12", NOW + 3)
        .unwrap();
    assert!(cancelled[0].attempt_cancelled);
    assert!(matches!(
        store
            .begin_attempt(SLUG, id, &Evidence::default(), NOW + 4)
            .unwrap(),
        Launch::Refused(_)
    ));
    assert_eq!(launches(&store, SLUG), 0);
    assert_eq!(carrier(&store.attempt_sources(SLUG, id), false), None);
}

#[test]
fn malformed_requests_and_unreadable_rows_start_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    // Rejected requests need not open the lazy database.
    store.save_ledger(SLUG, &Ledger::default()).unwrap();
    assert!(store.active_attempts(SLUG).is_empty());
    let key = investigate();
    let bad = [
        ask(
            &AttemptKey::new(" ", AttemptAction::Investigate, ""),
            owner("o"),
        ),
        ask(
            &AttemptKey::new("card:ab12", AttemptAction::Other, ""),
            owner("o"),
        ),
        ask(&key, owner("")),
        ask(&key, owner(&"x".repeat(MAX_FIELD + 1))),
        ReserveRequest {
            repository: Repository::default(),
            ..ask(&key, owner("o"))
        },
    ];
    for request in &bad {
        assert!(matches!(
            reserve(&store, request, NOW),
            Reservation::Refused(ClaimRefusal::Invalid(_))
        ));
    }
    assert_eq!(count(&raw(dir.path()), "attempts", SLUG), 0);

    // An active row that does not read holds its key: nothing is risked over it.
    let conn = raw(dir.path());
    conn.execute(
        "INSERT INTO attempts (project, repository, subject, action, target_rev, generation,
            state, held, created_at_ms, updated_at_ms, body)
         VALUES (?1, '/work/app', 'card:ab12', 'investigate', 'rev1', 1, 'running', 0, 1, 1,
            '{broken')",
        [SLUG],
    )
    .unwrap();
    assert_eq!(
        reserve(&store, &ask(&key, owner("owner:card:ab12")), NOW),
        Reservation::Refused(ClaimRefusal::Unreadable)
    );

    // A row a newer raum wrote, of an action this one does not know, is
    // neither started nor rewritten.
    conn.execute(
        "INSERT INTO attempts (project, repository, subject, action, target_rev, generation,
            state, held, created_at_ms, updated_at_ms, body)
         VALUES (?1, '/work/app', 'card:ab12', 'teleport', '', 1, 'running', 0, 1, 1,
            '{\"subject\":\"card:ab12\",\"action\":\"teleport\",\"state\":\"running\"}')",
        [SLUG],
    )
    .unwrap();
    let newer = conn.last_insert_rowid();
    let failed = Settlement::new(AttemptState::Failed, DecisionMode::Recovery);
    assert_eq!(settle(&store, newer, &failed, NOW), Settled::Missing);
    assert_eq!(
        store
            .begin_attempt(SLUG, newer, &Evidence::default(), NOW)
            .unwrap(),
        Launch::Missing
    );
    let state: String = conn
        .query_row("SELECT state FROM attempts WHERE id = ?1", [newer], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(state, "running");
}

// ---- the owner's decisions -------------------------------------------------

#[test]
fn a_declined_step_stays_with_the_owner_until_handed_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let fix = |target: &str| AttemptKey::new("card:ab12", AttemptAction::Fix, target);

    // doppel reserved a fix; the owner says "Not this one" before it starts.
    let id = new_attempt(reserve(
        &store,
        &ask(&fix("rev1"), auto("auto:card:ab12")),
        NOW,
    ))
    .id;
    let held = store
        .hold_for_owner(
            SLUG,
            &repo(),
            "card:ab12",
            &[AttemptAction::Fix],
            "you declined it",
            NOW + 1,
        )
        .unwrap();
    assert_eq!(held.len(), 1);
    assert!(held[0].held);
    assert_eq!(held[0].state, AttemptState::Cancelled);
    assert!(matches!(
        store
            .begin_attempt(SLUG, id, &Evidence::default(), NOW + 2)
            .unwrap(),
        Launch::Refused(_)
    ));

    // Allowed again in the settings, or at a new revision: still the owner's.
    for target in ["rev1", "rev2"] {
        assert_eq!(
            reserve(&store, &ask(&fix(target), auto("auto:card:ab12")), NOW + 3),
            Reservation::Refused(ClaimRefusal::HeldByOwner),
            "{target}"
        );
    }
    assert!(store.is_held(SLUG, "card:ab12", AttemptAction::Fix));
    // Other actions on the card are not held.
    assert!(!store.is_held(SLUG, "card:ab12", AttemptAction::Investigate));
    new_attempt(reserve(
        &store,
        &ask(&investigate(), auto("auto:card:ab12")),
        NOW + 3,
    ));

    // The owner's own click still starts it.
    let mine = new_attempt(reserve(
        &store,
        &ask(&fix("rev1"), owner("owner:card:ab12")),
        NOW + 4,
    ));
    assert_eq!(
        launch(&store, mine.id, NOW + 5).launched_by,
        Some(DecisionMode::Owner)
    );

    // Handed back: doppel may start it again, within the settings.
    assert_eq!(
        store
            .hand_back(SLUG, "card:ab12", AttemptAction::Fix, NOW + 6)
            .unwrap(),
        1
    );
    assert!(!store.is_held(SLUG, "card:ab12", AttemptAction::Fix));
    new_attempt(reserve(
        &store,
        &ask(&fix("rev2"), auto("auto:card:ab12")),
        NOW + 7,
    ));
    let receipts = store.attempt_receipts(SLUG, id);
    assert_eq!(
        effects(&receipts),
        vec![
            ReceiptEffect::Cancelled,
            ReceiptEffect::Held,
            ReceiptEffect::HandedBack
        ]
    );
}

#[test]
fn a_hold_is_recorded_before_any_attempt_exists() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let actions = [AttemptAction::Fix, AttemptAction::Push];
    // The owner took the card over before doppel tried anything.
    let held = store
        .hold_for_owner(
            SLUG,
            &repo(),
            "card:cd34",
            &actions,
            "you took it over",
            NOW,
        )
        .unwrap();
    assert_eq!(held.len(), 2);
    assert!(
        held.iter()
            .all(|a| a.held && a.state == AttemptState::Cancelled)
    );
    // Holding again writes nothing new.
    store
        .hold_for_owner(
            SLUG,
            &repo(),
            "card:cd34",
            &actions,
            "you took it over",
            NOW + 1,
        )
        .unwrap();
    for action in actions {
        let rows = store.attempts_of(SLUG, "card:cd34", action);
        assert_eq!(rows.len(), 1, "{action:?}");
        assert_eq!(
            effects(&store.attempt_receipts(SLUG, rows[0].id)),
            vec![ReceiptEffect::Held]
        );
        let key = AttemptKey::new("card:cd34", action, "c0ffee");
        assert_eq!(
            reserve(&store, &ask(&key, auto("auto:card:cd34")), NOW + 2),
            Reservation::Refused(ClaimRefusal::HeldByOwner)
        );
    }
}

#[test]
fn known_failures_cool_down_then_wait_for_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let key = AttemptKey::new("ci:build", AttemptAction::Step, "abc123");
    let failed = Settlement::new(AttemptState::Failed, DecisionMode::Automatic).note("CI says no");
    let mut now = NOW;
    for generation in 1..=MAX_AUTO_FAILURES {
        let attempt = new_attempt(reserve(&store, &ask(&key, auto("duty:d1")), now));
        assert_eq!(attempt.generation, generation);
        launch(&store, attempt.id, now);
        settle(&store, attempt.id, &failed, now + 1);
        if generation < MAX_AUTO_FAILURES {
            assert_eq!(
                reserve(&store, &ask(&key, auto("duty:d1")), now + 2),
                Reservation::Refused(ClaimRefusal::CoolingDown {
                    until_ms: now + 1 + RETRY_AFTER_FAILURE_MS
                })
            );
        }
        now += 1 + RETRY_AFTER_FAILURE_MS;
    }
    assert_eq!(
        reserve(&store, &ask(&key, auto("duty:d1")), now),
        Reservation::Refused(ClaimRefusal::RetryLimit)
    );
    // Only the owner's click tries again.
    let mine = new_attempt(reserve(&store, &ask(&key, owner("owner:duty:d1")), now));
    assert_eq!(mine.generation, MAX_AUTO_FAILURES + 1);
    assert_eq!(launches(&store, SLUG), MAX_AUTO_FAILURES as usize);
}

#[test]
fn an_uncertain_attempt_holds_its_key_until_seen_or_retried() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let key = AttemptKey::new("card:ab12", AttemptAction::Push, "c0ffee");
    let id = new_attempt(reserve(&store, &ask(&key, owner("owner:card:ab12")), NOW)).id;
    launch(&store, id, NOW + 1);
    let unknown = Settlement::new(AttemptState::Uncertain, DecisionMode::Recovery);
    assert!(matches!(
        settle(&store, id, &unknown, NOW + 2),
        Settled::Now(_)
    ));

    // Nobody starts it again blindly, the owner's plain click included…
    for asked in [auto("auto:card:ab12"), owner("owner:card:ab12")] {
        assert!(matches!(
            reserve(&store, &ask(&key, asked), NOW + 3),
            Reservation::Joined { attempt, .. } if attempt.id == id
        ));
    }
    // …until the owner explicitly asks to try again.
    let retry = ReserveRequest {
        explicit_retry: true,
        ..ask(&key, owner("owner:card:ab12"))
    };
    let next = new_attempt(reserve(&store, &retry, NOW + 4));
    assert_eq!(next.generation, 2);
    let old = store.attempt(SLUG, id).unwrap();
    assert_eq!(old.state, AttemptState::Failed);
    assert_eq!(
        effects(&store.attempt_receipts(SLUG, id)),
        vec![
            ReceiptEffect::Launched,
            ReceiptEffect::Uncertain,
            ReceiptEffect::Failed
        ]
    );
}

#[test]
fn a_result_and_its_cost_are_recorded_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let id = new_attempt(reserve(
        &store,
        &ask(&investigate(), auto("auto:card:ab12")),
        NOW,
    ))
    .id;
    let evidence = Evidence {
        run: Some("r1".into()),
        ..Evidence::default()
    };
    let go = store.begin_attempt(SLUG, id, &evidence, NOW + 1).unwrap();
    assert!(matches!(&go, Launch::Go(a) if a.evidence.run.as_deref() == Some("r1")));
    // Launching twice is refused: one paid start.
    assert!(matches!(
        store.begin_attempt(SLUG, id, &evidence, NOW + 2).unwrap(),
        Launch::Refused(_)
    ));
    // What it recorded first stays.
    let stale = Evidence {
        run: Some("r0".into()),
        session: Some("s1".into()),
        ..Evidence::default()
    };
    let recorded = store
        .record_evidence(SLUG, id, &stale, NOW + 2)
        .unwrap()
        .unwrap();
    assert_eq!(recorded.evidence.run.as_deref(), Some("r1"));
    assert_eq!(recorded.evidence.session.as_deref(), Some("s1"));

    let done = Settlement::new(AttemptState::Verified, DecisionMode::Automatic).cost(Some(12_000));
    assert!(matches!(
        settle(&store, id, &done, NOW + 3),
        Settled::Now(_)
    ));
    let late = [
        done.clone(),
        Settlement::new(AttemptState::Failed, DecisionMode::Automatic).cost(Some(9_000)),
        Settlement::new(AttemptState::Cancelled, DecisionMode::Recovery),
    ];
    for again in &late {
        assert!(matches!(
            settle(&store, id, again, NOW + 4),
            Settled::Already(_)
        ));
    }
    assert_eq!(costs(&store, SLUG), vec![12_000]);
    assert_eq!(store.attempt(SLUG, id).unwrap().cost_micros, Some(12_000));
    assert_eq!(launches(&store, SLUG), 1);
    assert_eq!(settle(&store, 9_999, &done, NOW), Settled::Missing);
    assert_eq!(
        store.record_evidence(SLUG, id, &stale, NOW + 5).unwrap(),
        None
    );

    // A caller's own receipt is written once per key.
    let push = NewReceipt {
        attempt_id: id,
        dedup_key: "push:c0ffee".into(),
        mode: DecisionMode::Automatic,
        effect: ReceiptEffect::Noted,
        ..NewReceipt::default()
    };
    assert!(store.record_receipt(SLUG, &push, NOW + 6).unwrap());
    assert!(!store.record_receipt(SLUG, &push, NOW + 7).unwrap());
    let missing = NewReceipt {
        attempt_id: 9_999,
        ..push
    };
    assert!(!store.record_receipt(SLUG, &missing, NOW + 8).unwrap());
}

#[test]
fn work_stays_with_the_repository_it_was_for() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let key = investigate();
    let id = new_attempt(reserve(&store, &ask(&key, auto("auto:card:ab12")), NOW)).id;
    let moved = Repository {
        root: "/work/fork".into(),
        remote: Some("https://github.com/x/fork".into()),
    };
    let elsewhere = ReserveRequest {
        repository: moved.clone(),
        ..ask(&key, auto("outcome:1#ci"))
    };
    assert_eq!(
        reserve(&store, &elsewhere, NOW + 1),
        Reservation::Refused(ClaimRefusal::OtherRepository)
    );
    // The check before launch says so too.
    let attempt = store.attempt(SLUG, id).unwrap();
    let sources = store.attempt_sources(SLUG, id);
    assert_eq!(
        launch_verdict(&attempt, &sources, &moved, &Overlap::Clear, false, |_| {
            Grant::Allowed
        }),
        LaunchVerdict::Stop(StopReason::OtherRepository)
    );
    // Its verified result is not inherited by the other checkout.
    launch(&store, id, NOW + 2);
    let done = Settlement::new(AttemptState::Verified, DecisionMode::Automatic);
    settle(&store, id, &done, NOW + 3);
    let fresh = new_attempt(reserve(&store, &elsewhere, NOW + 4));
    assert_eq!(fresh.repository, moved);
    // A remote that could not be read on one side still matches the checkout.
    assert!(repo().matches(&Repository {
        remote: None,
        ..repo()
    }));
    assert!(!repo().matches(&Repository {
        remote: Some("https://github.com/x/fork".into()),
        ..repo()
    }));
}

// ---- the check before launch -----------------------------------------------

fn row(reference: &str, provenance: Provenance, state: SourceState) -> AttemptSource {
    AttemptSource {
        id: 0,
        attempt_id: 1,
        source: SourceRef {
            reference: reference.into(),
            provenance,
            ..SourceRef::default()
        },
        state,
        created_at_ms: NOW,
        updated_at_ms: NOW,
    }
}

fn reserved() -> Attempt {
    Attempt {
        id: 1,
        project: SLUG.into(),
        repository: repo(),
        subject: "card:ab12".into(),
        action: AttemptAction::Investigate,
        target: "rev1".into(),
        generation: 1,
        state: AttemptState::Reserved,
        created_at_ms: NOW,
        updated_at_ms: NOW,
        ..Attempt::default()
    }
}

#[test]
fn every_source_is_checked_on_its_own_before_launch() {
    use Provenance::{Automatic, Outside, Owner};
    use SourceState::{Active, Cancelled};
    let attempt = reserved();
    let mine = row("owner:card:ab12", Owner, Active);
    let own = row("auto:card:ab12", Automatic, Active);
    let foreign = row("chat:outside", Outside, Active);
    let covered = Overlap::Covered("a session".into());
    let ambiguous = Overlap::Ambiguous("a session of unknown state".into());
    let verdict = |sources: &[AttemptSource],
                   overlap: &Overlap,
                   held: bool,
                   grant: &dyn Fn(&AttemptSource) -> Grant| {
        launch_verdict(&attempt, sources, &repo(), overlap, held, grant)
    };
    let allowed = |_: &AttemptSource| Grant::Allowed;
    let owner_only = |s: &AttemptSource| {
        if s.source.provenance == Owner {
            Grant::Allowed
        } else {
            Grant::NeedsOwner
        }
    };
    let go = LaunchVerdict::Go;
    let stop = LaunchVerdict::Stop;

    // The owner's request goes over overlap and holds.
    for overlap in [&Overlap::Clear, &covered, &ambiguous] {
        for held in [false, true] {
            assert_eq!(
                verdict(&[own.clone(), mine.clone()], overlap, held, &allowed),
                go(DecisionMode::Owner)
            );
        }
    }
    // doppel's own needs its grant, no hold, and nobody else on it.
    assert_eq!(
        verdict(std::slice::from_ref(&own), &Overlap::Clear, false, &allowed),
        go(DecisionMode::Automatic)
    );
    assert_eq!(
        verdict(std::slice::from_ref(&own), &Overlap::Clear, true, &allowed),
        stop(StopReason::HeldByOwner)
    );
    assert_eq!(
        verdict(std::slice::from_ref(&own), &covered, false, &allowed),
        stop(StopReason::Covered("a session".into()))
    );
    let waiting = verdict(std::slice::from_ref(&own), &ambiguous, false, &allowed);
    assert!(
        matches!(&waiting, LaunchVerdict::Stop(why) if why.waits()),
        "{waiting:?}"
    );
    assert_eq!(
        verdict(
            std::slice::from_ref(&own),
            &Overlap::Clear,
            false,
            &owner_only
        ),
        stop(StopReason::NeedsOwner)
    );
    assert_eq!(
        verdict(
            std::slice::from_ref(&own),
            &Overlap::Clear,
            false,
            &|_: &AttemptSource| Grant::Blocked
        ),
        stop(StopReason::NotAllowed)
    );
    // Outside text carries nothing, whatever the grant says.
    assert_eq!(
        verdict(
            std::slice::from_ref(&foreign),
            &Overlap::Clear,
            false,
            &allowed
        ),
        stop(StopReason::NotAllowed)
    );
    // A withdrawn source carries nothing either.
    let withdrawn = row("owner:card:ab12", Owner, Cancelled);
    assert_eq!(
        verdict(&[withdrawn], &Overlap::Clear, false, &allowed),
        stop(StopReason::NoSource)
    );
    // One source blocked, another allowed: the allowed one carries it, on its terms.
    let blocked_owner = |s: &AttemptSource| {
        if s.source.provenance == Owner {
            Grant::Blocked
        } else {
            Grant::Allowed
        }
    };
    assert_eq!(
        verdict(
            &[mine.clone(), own.clone()],
            &Overlap::Clear,
            false,
            &blocked_owner
        ),
        go(DecisionMode::Automatic)
    );
    // Only a reservation launches.
    let running = Attempt {
        state: AttemptState::Running,
        ..reserved()
    };
    assert_eq!(
        launch_verdict(&running, &[mine], &repo(), &Overlap::Clear, false, allowed),
        stop(StopReason::NotReserved)
    );
}

// ---- recovery ----------------------------------------------------------------

#[test]
fn recovery_adopts_proof_and_never_retries_blindly() {
    let here = repo();
    let running = Attempt {
        state: AttemptState::Running,
        launched_at_ms: Some(NOW),
        ..reserved()
    };
    let uncertain = Attempt {
        state: AttemptState::Uncertain,
        ..running.clone()
    };
    let step = |a: &Attempt, o: Observation| recovery_step(a, Some(&here), &o);

    // Stopped before it launched: nothing happened outside, and nothing
    // starts it again.
    assert!(matches!(
        step(&reserved(), Observation::Unknown),
        RecoveryStep::Settle {
            state: AttemptState::Cancelled,
            adopted: false,
            ..
        }
    ));
    // A result that is there is adopted, with its cost.
    for a in [&running, &uncertain] {
        assert!(matches!(
            step(
                a,
                Observation::Succeeded {
                    cost_micros: Some(7)
                }
            ),
            RecoveryStep::Settle {
                state: AttemptState::Verified,
                adopted: true,
                cost_micros: Some(7),
                ..
            }
        ));
    }
    // A proven failure is recorded as one.
    assert_eq!(
        step(
            &running,
            Observation::Failed("the run ended in an error".into())
        ),
        RecoveryStep::Settle {
            state: AttemptState::Failed,
            note: "the run ended in an error".into(),
            adopted: false,
            cost_micros: None,
        }
    );
    // Someone else has it now.
    assert_eq!(
        step(&running, Observation::TakenOver("you".into())),
        RecoveryStep::Release {
            note: "you took it over".into()
        }
    );
    // Still visibly at work: followed.
    assert_eq!(step(&running, Observation::Running), RecoveryStep::Keep);
    // Nothing tells: uncertain, and it stays that way.
    assert!(matches!(
        step(&running, Observation::Unknown),
        RecoveryStep::Settle {
            state: AttemptState::Uncertain,
            ..
        }
    ));
    assert_eq!(step(&uncertain, Observation::Unknown), RecoveryStep::Keep);
    // Another repository now: history there, never inherited.
    let moved = Repository {
        root: "/work/fork".into(),
        remote: None,
    };
    assert!(matches!(
        recovery_step(
            &running,
            Some(&moved),
            &Observation::Succeeded { cost_micros: None }
        ),
        RecoveryStep::Settle {
            state: AttemptState::Cancelled,
            ..
        }
    ));
    // Settled ones are left alone.
    for state in [
        AttemptState::Verified,
        AttemptState::Failed,
        AttemptState::Cancelled,
    ] {
        let settled = Attempt {
            state,
            ..running.clone()
        };
        assert_eq!(
            step(&settled, Observation::Succeeded { cost_micros: None }),
            RecoveryStep::Keep
        );
    }
}

#[test]
fn recovery_settles_each_attempt_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let id = new_attempt(reserve(
        &store,
        &ask(&investigate(), auto("auto:card:ab12")),
        NOW,
    ))
    .id;
    let running = launch(&store, id, NOW + 1);
    let step = recovery_step(
        &running,
        Some(&repo()),
        &Observation::Succeeded {
            cost_micros: Some(30_000),
        },
    );
    let after = store
        .recover_attempt(SLUG, &running, &step, NOW + 5)
        .unwrap()
        .unwrap();
    assert_eq!(after.state, AttemptState::Verified);
    // Another restart, or a late writer, changes nothing.
    assert_eq!(
        store
            .recover_attempt(SLUG, &running, &step, NOW + 6)
            .unwrap(),
        None
    );
    let receipts = store.attempt_receipts(SLUG, id);
    assert_eq!(
        effects(&receipts),
        vec![ReceiptEffect::Launched, ReceiptEffect::Verified]
    );
    assert!(receipts[1].adopted);
    assert_eq!(receipts[1].mode, DecisionMode::Recovery);
    assert_eq!(costs(&store, SLUG), vec![30_000]);

    // Taken over: left to whoever has it, and held for the owner.
    let fix = AttemptKey::new("card:ab12", AttemptAction::Fix, "rev1");
    let id = new_attempt(reserve(&store, &ask(&fix, auto("auto:card:ab12")), NOW)).id;
    let running = launch(&store, id, NOW + 1);
    let release = RecoveryStep::Release {
        note: "you took it over".into(),
    };
    let released = store
        .recover_attempt(SLUG, &running, &release, NOW + 7)
        .unwrap()
        .unwrap();
    assert_eq!(released.state, AttemptState::Cancelled);
    assert!(released.held);
    assert_eq!(
        reserve(&store, &ask(&fix, auto("auto:card:ab12")), NOW + 8),
        Reservation::Refused(ClaimRefusal::HeldByOwner)
    );
    assert_eq!(
        store
            .recover_attempt(SLUG, &running, &RecoveryStep::Keep, NOW + 9)
            .unwrap(),
        None
    );
    assert_eq!(costs(&store, SLUG), vec![30_000]);
}

// ---- schema ------------------------------------------------------------------

/// Where the delegation migration sits in `MIGRATIONS`.
fn delegation_migration() -> usize {
    MIGRATIONS
        .iter()
        .position(|sql| sql.contains("CREATE TABLE IF NOT EXISTS attempts ("))
        .expect("the delegation migration is in MIGRATIONS")
}

fn fixture_ledger() -> Ledger {
    Ledger {
        items: vec![DoppelItem {
            id: "ab12".into(),
            title: "CI is red".into(),
            ..DoppelItem::default()
        }],
        runs: vec![RunRecord {
            id: "r1".into(),
            at_ms: 5,
            model: "m".into(),
            cost_usd: Some(0.25),
            ..RunRecord::default()
        }],
        paused: true,
        ..Ledger::default()
    }
}

/// The developer's message 1.
fn said() -> ThreadMessage {
    ThreadMessage {
        seq: 1,
        at_ms: 6,
        role: ThreadRole::User,
        text: "always run the linter".into(),
        ..ThreadMessage::default()
    }
}

/// An effect of message 1 that still owes its config write.
fn pending_effect() -> MessageEffect {
    MessageEffect {
        pending_write: true,
        ..MessageEffect::new(
            1,
            Effect::Instruction {
                text: "always run the linter".into(),
                watch: None,
                lean: Lean::Less,
                scope: MessageScope::Project,
                global_hint: false,
                rule_id: None,
            },
            EffectState::Applied,
            6,
        )
    }
}

fn condition() -> NewDuty {
    NewDuty {
        kind: DutyKind::Condition,
        subject: "ci:build".into(),
        title: "CI is red".into(),
        ..NewDuty::default()
    }
}

/// A database as raum wrote it just before attempts existed, for project
/// `a`: a ledger, a message, an open duty and an effect still owing its
/// config write. Returns its schema version.
fn database_before_delegation(dir: &Path) -> usize {
    let before = delegation_migration();
    let mut conn = raw(dir);
    let tx = conn.transaction().unwrap();
    for (i, sql) in MIGRATIONS[..before].iter().enumerate() {
        if i + 1 == UPGRADE_AT {
            add_missing_columns(&tx).unwrap();
        }
        tx.execute_batch(sql).unwrap();
    }
    tx.pragma_update(None, "user_version", i64::try_from(before).unwrap())
        .unwrap();
    tx.pragma_update(None, "application_id", SCHEMA_MARK)
        .unwrap();
    write_ledger(&tx, "a", &LedgerRows::split(&fixture_ledger()).unwrap()).unwrap();
    insert_seq(&tx, "a", &said()).unwrap();
    let duty: Duty = condition().into_duty("d1".into(), 5);
    tx.execute(
        "INSERT INTO duties (project, id, kind, subject, state, next_actor, due_ms,
            retry_at_ms, created_at_ms, updated_at_ms, body)
         VALUES ('a', ?1, ?2, ?3, ?4, ?5, NULL, NULL, 5, 5, ?6)",
        params![
            duty.id,
            duty.kind.as_str(),
            duty.subject,
            duty.state.as_str(),
            duty.next_actor.as_str(),
            serde_json::to_string(&duty).unwrap(),
        ],
    )
    .unwrap();
    insert_effect(&tx, "a", &pending_effect()).unwrap();
    tx.commit().unwrap();
    before
}

/// Everything the fixture held is there, nothing was quarantined, and the
/// keys that keep work from being done twice still hold.
fn assert_kept(store: &DoppelStore, dir: &Path) {
    // The first store operation opens the database and migrates it.
    assert_eq!(store.load_ledger("a"), fixture_ledger());
    assert!(quarantined(dir).is_empty());
    assert_eq!(
        schema(&raw(dir)),
        (i64::try_from(MIGRATIONS.len()).unwrap(), SCHEMA_MARK)
    );
    let thread = store.read_thread("a", 10);
    assert_eq!(thread.iter().map(|m| m.seq).collect::<Vec<_>>(), vec![1]);
    assert_eq!(store.duties("a", DutyFilter::Live).len(), 1);
    let pending = store.pending_writes_all();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].0, "a");
    assert!(matches!(
        store.open_duty("a", condition(), 9).unwrap(),
        Opened::Existing(_)
    ));
    let again = TurnWrite {
        message_seq: 1,
        ledger: None,
        effects: vec![pending_effect()],
        receipts: Vec::new(),
        ingest: None,
    };
    assert_eq!(store.commit_turn("a", again).unwrap(), TurnWritten::Already);
    assert_eq!(store.effects_for("a", 1).len(), 1);
}

#[test]
fn an_older_database_gains_attempts_and_keeps_everything() {
    let dir = tempfile::tempdir().unwrap();
    database_before_delegation(dir.path());
    let store = DoppelStore::new(dir.path());
    assert_kept(&store, dir.path());
    let indexes: Vec<String> = raw(dir.path())
        .prepare(
            "SELECT name FROM sqlite_master
             WHERE type = 'index' AND tbl_name IN ('attempts', 'action_receipts')
               AND sql IS NOT NULL
             ORDER BY name",
        )
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        indexes,
        vec![
            "action_receipts_by_attempt",
            "action_receipts_by_time",
            "action_receipts_dedup",
            "attempts_active",
            "attempts_by_state",
            "attempts_generation",
            "attempts_held",
        ]
    );
    // The new tables work at once.
    let id = new_attempt(
        store
            .reserve_attempt("a", &ask(&investigate(), auto("auto:card:ab12")), NOW)
            .unwrap(),
    )
    .id;
    store
        .begin_attempt("a", id, &Evidence::default(), NOW + 1)
        .unwrap();

    // A restart reads the same rows and migrates nothing again.
    drop(store);
    let again = DoppelStore::new(dir.path());
    assert_kept(&again, dir.path());
    let active = again.active_attempts_all();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].project, "a");
    assert_eq!(active[0].state, AttemptState::Running);
    assert!(matches!(
        again
            .reserve_attempt("a", &ask(&investigate(), owner("owner:card:ab12")), NOW + 2)
            .unwrap(),
        Reservation::Joined { attempt, .. } if attempt.id == id
    ));
}

#[test]
fn a_failed_migration_keeps_the_old_database_and_the_next_open_retries() {
    let dir = tempfile::tempdir().unwrap();
    let before = database_before_delegation(dir.path());
    {
        let mut conn = raw(dir.path());
        // Something in the way of the migration's last table: it fails after
        // creating the others.
        conn.execute_batch("CREATE VIEW action_receipts AS SELECT 1 AS x;")
            .unwrap();
        assert!(migrate(&mut conn).is_err());
        let store = DoppelStore::new(dir.path());
        assert!(store.with_db(None, |_| Ok(())).is_err());
        drop(store);
        drop(conn);
        let conn = raw(dir.path());
        // Rolled back whole: the old version, none of the new tables, every
        // old row.
        assert_eq!(schema(&conn), (i64::try_from(before).unwrap(), SCHEMA_MARK));
        assert!(!has_table(&conn, "attempts"));
        assert!(!has_table(&conn, "attempt_sources"));
        for table in [
            "ledger_items",
            "ledger_runs",
            "thread",
            "duties",
            "message_effects",
        ] {
            assert_eq!(count(&conn, table, "a"), 1, "{table}");
        }
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM message_effects WHERE pending_write = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pending, 1);
        conn.execute_batch("DROP VIEW action_receipts;").unwrap();
    }
    // The next open migrates it.
    let store = DoppelStore::new(dir.path());
    assert_kept(&store, dir.path());
    new_attempt(
        store
            .reserve_attempt("a", &ask(&investigate(), owner("owner:card:ab12")), NOW)
            .unwrap(),
    );
}

#[test]
fn attempts_move_with_an_adopted_project_and_go_when_it_is_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let request = ask(&investigate(), auto("auto:card:ab12"));
    let id = new_attempt(store.reserve_attempt("old", &request, NOW).unwrap()).id;
    store
        .begin_attempt("old", id, &Evidence::default(), NOW + 1)
        .unwrap();
    // A project whose only data is an attempt has data.
    store
        .note_removed("old", Path::new("/work/app"), NOW + 2)
        .unwrap();
    let adopted = store
        .adopt_removed(Path::new("/work/app"), "new", &[])
        .unwrap();
    assert_eq!(adopted.as_deref(), Some("old"));
    let moved = store.attempt("new", id).unwrap();
    assert_eq!(moved.project, "new");
    assert_eq!(moved.state, AttemptState::Running);
    assert_eq!(store.attempt_sources("new", id).len(), 1);
    assert_eq!(store.attempt_receipts("new", id).len(), 1);
    assert!(store.attempt("old", id).is_none());
    // The retired slug takes no more claims.
    assert!(store.reserve_attempt("old", &request, NOW + 3).is_err());

    store.forget("new");
    let conn = raw(dir.path());
    for table in ["attempts", "attempt_sources", "action_receipts"] {
        assert_eq!(count(&conn, table, "new"), 0, "{table}");
    }
}
