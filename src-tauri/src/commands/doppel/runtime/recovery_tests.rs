//! What a restart does with the attempts that were active when raum
//! stopped (`recover_in`): exits injected before the launch, after the
//! external effect, and before the receipt was committed.

use raum_core::doppel::store::delegation::{
    AttemptAction, AttemptKey, AttemptState, ClaimRefusal, Evidence, Launch, Provenance,
    ReceiptEffect, Repository, Reservation, ReserveRequest, SourceKind, SourceRef,
};
use raum_core::doppel::{DoppelItem, DoppelStore, ItemStatus, Ledger, RunOutcome, RunRecord};

use super::*;
use crate::commands::doppel::DoppelService;
use crate::commands::doppel::delegation::{CUT_OFF, SessionSeen, card_subject, may_rerun_cut_off};

const SLUG: &str = "app";
const NOW: u64 = 1_796_000_000_000;
/// When raum started again.
const START: u64 = NOW + 60_000;

fn repo() -> Repository {
    Repository {
        root: "/work/app".into(),
        remote: Some("https://github.com/o/app".into()),
    }
}

fn here(slug: &str) -> Option<Repository> {
    (slug == SLUG).then(repo)
}

fn gone(_: &str) -> SessionSeen {
    SessionSeen::Gone
}

fn empty(_: &str) -> Ledger {
    Ledger::default()
}

fn source(provenance: Provenance, subject: &str) -> SourceRef {
    let who = if provenance == Provenance::Owner {
        "owner"
    } else {
        "auto"
    };
    SourceRef {
        kind: SourceKind::Other,
        reference: format!("{who}:{subject}"),
        provenance,
        ..SourceRef::default()
    }
}

fn investigate() -> AttemptKey {
    AttemptKey::new(card_subject("ab12"), AttemptAction::Investigate, "")
}

fn request(key: &AttemptKey, provenance: Provenance) -> ReserveRequest {
    ReserveRequest {
        repository: repo(),
        key: key.clone(),
        source: source(provenance, &key.subject),
        explicit_retry: provenance == Provenance::Owner,
    }
}

/// An attempt reserved at `at`, and launched with `evidence` unless that
/// is `None`; then raum stops. Returns its id.
fn left_at(
    store: &DoppelStore,
    key: &AttemptKey,
    provenance: Provenance,
    at: u64,
    evidence: Option<Evidence>,
) -> i64 {
    let Reservation::New(attempt) = store
        .reserve_attempt(SLUG, &request(key, provenance), at)
        .unwrap()
    else {
        panic!("not reserved");
    };
    if let Some(evidence) = evidence {
        assert!(matches!(
            store
                .begin_attempt(SLUG, attempt.id, &evidence, at + 1)
                .unwrap(),
            Launch::Go(_)
        ));
    }
    attempt.id
}

fn effects(store: &DoppelStore, id: i64) -> Vec<ReceiptEffect> {
    store
        .attempt_receipts(SLUG, id)
        .iter()
        .map(|r| r.effect)
        .collect()
}

fn costs(store: &DoppelStore) -> Vec<u64> {
    store
        .receipts_since(SLUG, 0)
        .iter()
        .filter_map(|r| r.cost_micros)
        .collect()
}

fn launches(store: &DoppelStore) -> usize {
    store
        .receipts_since(SLUG, 0)
        .iter()
        .filter(|r| r.effect == ReceiptEffect::Launched)
        .count()
}

fn with_card(item: DoppelItem) -> Ledger {
    Ledger {
        items: vec![item],
        ..Ledger::default()
    }
}

fn card() -> DoppelItem {
    DoppelItem {
        id: "ab12".into(),
        title: "CI is red".into(),
        status: ItemStatus::Open,
        ..DoppelItem::default()
    }
}

#[test]
fn an_exit_before_the_launch_starts_nothing_again() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let id = left_at(&store, &investigate(), Provenance::Automatic, NOW, None);

    let recovered = recover_in(&store, START, here, empty, gone);
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].before, AttemptState::Reserved);
    assert_eq!(recovered[0].after.state, AttemptState::Cancelled);
    // Nothing was launched, nothing paid, nothing started now.
    assert_eq!(effects(&store, id), vec![ReceiptEffect::Cancelled]);
    assert!(costs(&store).is_empty());
    assert_eq!(launches(&store), 0);
    // The next start finds nothing left.
    assert!(recover_in(&store, START + 1, here, empty, gone).is_empty());
}

#[test]
fn a_result_that_arrived_is_adopted_with_its_cost_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let evidence = Evidence {
        run: Some("r1".into()),
        ..Evidence::default()
    };
    let id = left_at(
        &store,
        &investigate(),
        Provenance::Owner,
        NOW,
        Some(evidence),
    );
    // The run finished and was recorded; raum stopped before the receipt.
    let ledger = Ledger {
        runs: vec![RunRecord {
            id: "r1".into(),
            at_ms: NOW + 30_000,
            cost_usd: Some(0.25),
            outcome: RunOutcome::Changed,
            ..RunRecord::default()
        }],
        ..Ledger::default()
    };
    let recorded = |_: &str| ledger.clone();

    let recovered = recover_in(&store, START, here, recorded, gone);
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].after.state, AttemptState::Verified);
    let receipts = store.attempt_receipts(SLUG, id);
    assert_eq!(
        effects(&store, id),
        vec![ReceiptEffect::Launched, ReceiptEffect::Verified]
    );
    assert!(receipts[1].adopted);
    assert_eq!(costs(&store), vec![250_000]);
    // Another start counts nothing twice.
    assert!(recover_in(&store, START + 1, here, recorded, gone).is_empty());
    assert_eq!(costs(&store), vec![250_000]);
    assert_eq!(launches(&store), 1);
}

#[test]
fn a_fix_whose_session_started_before_its_receipt_is_adopted() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let fix = AttemptKey::new(card_subject("ab12"), AttemptAction::Fix, "");
    let id = left_at(
        &store,
        &fix,
        Provenance::Automatic,
        NOW,
        Some(Evidence::default()),
    );
    // The session started and the card says so; the receipt never came.
    let started = with_card(DoppelItem {
        status: ItemStatus::Claimed,
        claimed_by: Some("s1".into()),
        fix_session: Some("s1".into()),
        dispatched_at_ms: NOW + 2,
        ..card()
    });
    let recovered = recover_in(&store, START, here, |_: &str| started.clone(), gone);
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].after.state, AttemptState::Verified);
    assert!(store.attempt_receipts(SLUG, id)[1].adopted);
    // Asked for again, it shares that result: no second fix.
    assert!(matches!(
        store
            .reserve_attempt(SLUG, &request(&fix, Provenance::Automatic), START + 1)
            .unwrap(),
        Reservation::Joined { .. }
    ));
    assert_eq!(launches(&store), 1);
}

#[test]
fn a_run_raum_stopped_fails_and_is_started_again_at_most_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let evidence = Evidence {
        run: Some("r1".into()),
        ..Evidence::default()
    };
    left_at(
        &store,
        &investigate(),
        Provenance::Automatic,
        NOW,
        Some(evidence),
    );
    // It ran inside raum and left no run: it can never deliver.
    let recovered = recover_in(&store, START, here, empty, gone);
    assert_eq!(recovered[0].after.state, AttemptState::Failed);
    assert_eq!(recovered[0].after.note.as_deref(), Some(CUT_OFF));
    // Not tried again blindly: doppel's own waits after a known failure.
    assert!(matches!(
        store
            .reserve_attempt(
                SLUG,
                &request(&investigate(), Provenance::Automatic),
                START + 1
            )
            .unwrap(),
        Reservation::Refused(ClaimRefusal::CoolingDown { .. })
    ));
    // The owner's cut-off investigation is started again once…
    assert!(may_rerun_cut_off(&store, SLUG, "ab12"));
    let again = Evidence {
        run: Some("r2".into()),
        ..Evidence::default()
    };
    left_at(
        &store,
        &investigate(),
        Provenance::Owner,
        START + 2,
        Some(again),
    );
    let later = START + 10 * 60_000;
    let recovered = recover_in(&store, later, here, empty, gone);
    assert_eq!(recovered[0].after.state, AttemptState::Failed);
    // …and cut off again, it waits for a click.
    assert!(!may_rerun_cut_off(&store, SLUG, "ab12"));
    // Neither left a cost to count.
    assert!(costs(&store).is_empty());
    assert_eq!(launches(&store), 2);
}

#[test]
fn a_push_nothing_shows_stays_uncertain_until_it_is_seen() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let push = AttemptKey::new(card_subject("ab12"), AttemptAction::Push, "c0ffee");
    let evidence = Evidence {
        commit: Some("c0ffee".into()),
        ..Evidence::default()
    };
    let id = left_at(&store, &push, Provenance::Owner, NOW, Some(evidence));
    let pushed = |commit: Option<&str>| {
        with_card(DoppelItem {
            status: ItemStatus::Landed,
            fix_pushed: commit.map(str::to_string),
            ..card()
        })
    };

    let recovered = recover_in(&store, START, here, |_: &str| pushed(None), gone);
    assert_eq!(recovered[0].after.state, AttemptState::Uncertain);
    // Nothing starts it again meanwhile, the owner's plain request included.
    let plain = ReserveRequest {
        explicit_retry: false,
        ..request(&push, Provenance::Owner)
    };
    assert!(matches!(
        store.reserve_attempt(SLUG, &plain, START + 1).unwrap(),
        Reservation::Joined { attempt, .. } if attempt.state == AttemptState::Uncertain
    ));
    // A start that still sees nothing leaves it.
    assert!(recover_in(&store, START + 10, here, |_: &str| pushed(None), gone).is_empty());
    // Once the commit shows, it is adopted, once.
    let recovered = recover_in(
        &store,
        START + 20,
        here,
        |_: &str| pushed(Some("c0ffee")),
        gone,
    );
    assert_eq!(recovered[0].after.state, AttemptState::Verified);
    assert!(
        recover_in(
            &store,
            START + 30,
            here,
            |_: &str| pushed(Some("c0ffee")),
            gone
        )
        .is_empty()
    );
    assert_eq!(
        effects(&store, id),
        vec![
            ReceiptEffect::Launched,
            ReceiptEffect::Uncertain,
            ReceiptEffect::Verified
        ]
    );
    assert_eq!(launches(&store), 1);
}

#[test]
fn work_taken_over_meanwhile_is_left_to_whoever_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let fix = AttemptKey::new(card_subject("ab12"), AttemptAction::Fix, "");
    left_at(
        &store,
        &fix,
        Provenance::Automatic,
        NOW,
        Some(Evidence::default()),
    );
    let taken = with_card(DoppelItem {
        fix_taken_over: true,
        ..card()
    });
    let recovered = recover_in(&store, START, here, |_: &str| taken.clone(), gone);
    assert_eq!(recovered[0].after.state, AttemptState::Cancelled);
    assert!(recovered[0].after.held);
    assert!(matches!(
        store
            .reserve_attempt(SLUG, &request(&fix, Provenance::Automatic), START + 1)
            .unwrap(),
        Reservation::Refused(ClaimRefusal::HeldByOwner)
    ));
}

#[test]
fn only_attempts_from_before_this_start_in_a_known_repository_are_touched() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let evidence = Evidence {
        run: Some("r1".into()),
        ..Evidence::default()
    };
    // Made by this start itself: left alone.
    let fresh = left_at(
        &store,
        &investigate(),
        Provenance::Automatic,
        START + 5,
        Some(evidence.clone()),
    );
    assert!(recover_in(&store, START, here, empty, gone).is_empty());
    assert_eq!(
        store.attempt(SLUG, fresh).unwrap().state,
        AttemptState::Running
    );

    // A project raum does not know now: left for a start that does.
    assert!(recover_in(&store, START + 10, |_: &str| None, empty, gone).is_empty());
    assert_eq!(
        store.attempt(SLUG, fresh).unwrap().state,
        AttemptState::Running
    );

    // The project points at another repository now: history there.
    let moved = |_: &str| {
        Some(Repository {
            root: "/work/fork".into(),
            remote: None,
        })
    };
    let recovered = recover_in(&store, START + 10, moved, empty, gone);
    assert_eq!(recovered[0].after.state, AttemptState::Cancelled);
    assert_eq!(
        recovered[0].after.note.as_deref(),
        Some("the project points at another repository now")
    );
}

#[test]
fn what_the_restart_left_unknown_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    let push = AttemptKey::new(card_subject("ab12"), AttemptAction::Push, "c0ffee");
    let evidence = Evidence {
        commit: Some("c0ffee".into()),
        ..Evidence::default()
    };
    left_at(svc.store(), &push, Provenance::Owner, NOW, Some(evidence));
    let recovered = recover_in(svc.store(), START, here, |_: &str| with_card(card()), gone);
    assert_eq!(tell_uncertain(&svc, &recovered), vec![SLUG.to_string()]);
    let thread = svc.store().read_thread(SLUG, 10);
    assert_eq!(thread.len(), 1);
    assert_eq!(thread[0].item_id.as_deref(), Some("ab12"));
    assert!(
        thread[0].text.contains("the push of my fix"),
        "{}",
        thread[0].text
    );
}

#[test]
fn a_release_worker_receipt_survives_a_crash_before_the_job_update() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    for (pr, session, expected) in [
        (12, Some("worker"), AttemptState::Verified),
        (13, None, AttemptState::Uncertain),
    ] {
        let key = AttemptKey::new(format!("release:{pr}:0.3.0"), AttemptAction::Fix, "abc");
        let id = left_at(
            &store,
            &key,
            Provenance::Automatic,
            NOW,
            Some(Evidence {
                branch: Some("doppel/draft".into()),
                pr: Some(pr),
                commit: Some("abc".into()),
                external: Some("/draft".into()),
                ..Evidence::default()
            }),
        );
        if let Some(session) = session {
            store
                .record_evidence(
                    SLUG,
                    id,
                    &Evidence {
                        session: Some(session.into()),
                        ..Evidence::default()
                    },
                    NOW + 2,
                )
                .unwrap();
        }
        let recovered = recover_in(&store, START, here, empty, gone);
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].after.state, expected);
        assert!(recover_in(&store, START + 1, here, empty, gone).is_empty());
    }
    assert_eq!(launches(&store), 2);
}
