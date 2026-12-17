use super::*;
use crate::doppel::model::{DoppelItem, MergedPr, Reported, Revert};
use crate::doppel::store::delegation::{
    AttemptKey, Evidence, Launch, Observation, Repository, Reservation, ReserveRequest, Settled,
    Settlement, SourceRef, recovery_step,
};
use crate::doppel::tally::DAY_MS;

const NOW: u64 = 100 * DAY_MS + 15 * 60 * 60 * 1000;
const SINCE: u64 = (NOW / DAY_MS - 6) * DAY_MS;
const SLUG: &str = "p";
const HOUR: u64 = 60 * 60 * 1000;

fn repo() -> Repository {
    Repository {
        root: "/work/p".into(),
        remote: None,
    }
}

fn ask(
    subject: &str,
    action: AttemptAction,
    kind: SourceKind,
    provenance: Provenance,
) -> ReserveRequest {
    ReserveRequest {
        repository: repo(),
        key: AttemptKey::new(subject, action, "abc1234"),
        source: SourceRef {
            kind,
            reference: format!("{kind:?}:{provenance:?}:{subject}"),
            provenance,
            ..SourceRef::default()
        },
        explicit_retry: false,
    }
}

/// An accepted responsibility asks for an investigation of `subject`.
fn delegated(subject: &str) -> ReserveRequest {
    ask(
        subject,
        AttemptAction::Investigate,
        SourceKind::Responsibility,
        Provenance::Automatic,
    )
}

/// The owner clicks Investigate on `subject`.
fn clicked(subject: &str) -> ReserveRequest {
    ask(
        subject,
        AttemptAction::Investigate,
        SourceKind::Click,
        Provenance::Owner,
    )
}

/// The attempt `request` made or joined.
fn reserve(store: &DoppelStore, request: &ReserveRequest, at: u64) -> i64 {
    match store.reserve_attempt(SLUG, request, at).unwrap() {
        Reservation::New(a) => a.id,
        Reservation::Joined { attempt, .. } => attempt.id,
        Reservation::Refused(why) => panic!("refused: {why:?}"),
    }
}

/// Launch attempt `id`; whose request carried it.
fn launch(store: &DoppelStore, id: i64, evidence: &Evidence, at: u64) -> DecisionMode {
    match store.begin_attempt(SLUG, id, evidence, at).unwrap() {
        Launch::Go(a) => a.launched_by.unwrap(),
        other => panic!("not launched: {other:?}"),
    }
}

fn settle(store: &DoppelStore, id: i64, state: AttemptState, at: u64) {
    let settled = store
        .settle_attempt(
            SLUG,
            id,
            &Settlement::new(state, DecisionMode::Automatic),
            at,
        )
        .unwrap();
    assert!(matches!(settled, Settled::Now(_)), "{settled:?}");
}

/// doppel investigates `subject` on its own for a responsibility, and code
/// verifies the decision at `at`.
fn done_unasked(store: &DoppelStore, subject: &str, at: u64) -> i64 {
    let id = reserve(store, &delegated(subject), at - 2);
    assert_eq!(
        launch(store, id, &Evidence::default(), at - 1),
        DecisionMode::Automatic
    );
    settle(store, id, AttemptState::Verified, at);
    id
}

fn week_in(store: &DoppelStore, ledger: &Ledger, duties: &[Duty]) -> Results {
    results(
        SLUG,
        &attempt_records(store, SLUG, SINCE),
        ledger,
        duties,
        SINCE,
        NOW,
    )
}

fn week(store: &DoppelStore) -> Results {
    week_in(store, &Ledger::default(), &[])
}

fn counts(r: &Results) -> [u32; 7] {
    [
        r.eligible,
        r.unasked,
        r.verified,
        r.stepped_in,
        r.unnecessary,
        r.corrected,
        r.reverted,
    ]
}

fn kinds(r: &Results) -> Vec<LinkKind> {
    r.links.iter().map(|l| l.kind).collect()
}

#[test]
fn a_shared_result_counts_once_and_survives_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    // A responsibility and two goals ask for the same investigation: one
    // attempt, three sources.
    let at = NOW - 2 * DAY_MS;
    let shared = reserve(&store, &delegated("duty:inc1"), at);
    for goal in ["o1", "o2"] {
        let mut request = delegated("duty:inc1");
        request.source.kind = SourceKind::Outcome;
        request.source.reference = format!("outcome:{goal}#ci");
        assert_eq!(reserve(&store, &request, at + 1), shared);
    }
    launch(&store, shared, &Evidence::default(), at + 2);
    settle(&store, shared, AttemptState::Verified, at + 3);
    // Another one is running when raum stops.
    let cut = reserve(&store, &delegated("duty:inc2"), NOW - DAY_MS);
    launch(&store, cut, &Evidence::default(), NOW - DAY_MS + 1);
    drop(store);

    // After the restart its result is there: adopted once.
    let store = DoppelStore::new(dir.path());
    let running = store.attempt(SLUG, cut).unwrap();
    let found = Observation::Succeeded { cost_micros: None };
    let step = recovery_step(&running, Some(&repo()), &found);
    assert!(
        store
            .recover_attempt(SLUG, &running, &step, NOW - HOUR)
            .unwrap()
            .is_some()
    );
    let first = week(&store);
    assert_eq!(counts(&first), [2, 2, 2, 0, 0, 0, 0], "{first:?}");
    assert_eq!(kinds(&first), [LinkKind::Unasked, LinkKind::Unasked]);
    drop(store);

    // Another restart, and recovery again: nothing changes, nothing counts
    // twice.
    let store = DoppelStore::new(dir.path());
    let verified = store.attempt(SLUG, cut).unwrap();
    let step = recovery_step(&verified, Some(&repo()), &found);
    assert!(
        store
            .recover_attempt(SLUG, &verified, &step, NOW)
            .unwrap()
            .is_none()
    );
    assert_eq!(week(&store), first);
}

#[test]
fn a_correction_takes_the_credit_back_whenever_it_comes() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let id = done_unasked(&store, "duty:inc1", NOW - 4 * DAY_MS);
    assert_eq!(counts(&week(&store)), [1, 1, 1, 0, 0, 0, 0]);

    // Three days later the owner says the result was wrong: once.
    assert!(
        store
            .record_receipt(SLUG, &correction(id), NOW - DAY_MS)
            .unwrap()
    );
    assert!(!store.record_receipt(SLUG, &correction(id), NOW).unwrap());
    let corrected = week(&store);
    assert_eq!(counts(&corrected), [1, 0, 0, 0, 0, 1, 0], "{corrected:?}");
    assert_eq!(kinds(&corrected), [LinkKind::Corrected]);

    // A result from before the week corrected now counts as a correction
    // in this week, on its own job, and is no new occurrence here.
    let old = done_unasked(&store, "duty:inc0", NOW - 10 * DAY_MS);
    store
        .record_receipt(SLUG, &correction(old), NOW - HOUR)
        .unwrap();
    assert_eq!(counts(&week(&store)), [1, 0, 0, 0, 0, 2, 0]);
}

#[test]
fn a_callers_receipt_neither_verifies_nor_takes_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    // A receipt a caller writes does not verify a running attempt.
    let running = reserve(&store, &delegated("duty:inc1"), NOW - DAY_MS);
    launch(&store, running, &Evidence::default(), NOW - DAY_MS + 1);
    let claimed = NewReceipt {
        attempt_id: running,
        dedup_key: format!("a{running}:claimed"),
        mode: DecisionMode::Automatic,
        effect: ReceiptEffect::Verified,
        cost_micros: None,
        note: None,
    };
    assert!(store.record_receipt(SLUG, &claimed, NOW - HOUR).unwrap());
    // A correction or an "unnecessary" not in the owner's name is no word of
    // theirs.
    let kept = done_unasked(&store, "duty:inc2", NOW - DAY_MS);
    for note in [correction(kept), unnecessary(kept)] {
        let forged = NewReceipt {
            mode: DecisionMode::Automatic,
            ..note
        };
        assert!(store.record_receipt(SLUG, &forged, NOW - HOUR).unwrap());
    }
    assert_eq!(counts(&week(&store)), [2, 1, 1, 0, 0, 0, 0]);
}

#[test]
fn silence_and_no_delegation_claim_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    // Nothing observed: no denominator.
    assert_eq!(week(&store), Results::default());

    // doppel's own investigation from a look: a verified result, but nothing
    // it was given.
    let look = ask(
        "card:c1",
        AttemptAction::Investigate,
        SourceKind::Look,
        Provenance::Automatic,
    );
    let id = reserve(&store, &look, NOW - DAY_MS);
    launch(&store, id, &Evidence::default(), NOW - DAY_MS + 1);
    settle(&store, id, AttemptState::Verified, NOW - DAY_MS + 2);
    assert_eq!(counts(&week(&store)), [0, 0, 1, 0, 0, 0, 0]);

    // A responsibility's investigation that waits for a click nobody gave:
    // eligible, not done, and nobody stepped in or called it unnecessary.
    let waiting = reserve(&store, &delegated("duty:inc1"), NOW - HOUR);
    settle(&store, waiting, AttemptState::Cancelled, NOW - HOUR + 1);
    assert_eq!(counts(&week(&store)), [1, 0, 1, 0, 0, 0, 0]);

    // Only the owner's word makes that question unnecessary.
    assert!(
        store
            .record_receipt(SLUG, &unnecessary(waiting), NOW)
            .unwrap()
    );
    let said = week(&store);
    assert_eq!(counts(&said), [1, 0, 1, 0, 1, 0, 0]);
    assert_eq!(kinds(&said), [LinkKind::Unnecessary]);
}

#[test]
fn the_owner_stepping_in_is_counted_apart() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let t = NOW - 2 * DAY_MS;
    // Investigations wait for a click: the owner starts it.
    let handed = reserve(&store, &delegated("duty:inc1"), t);
    settle(&store, handed, AttemptState::Cancelled, t + 1);
    let theirs = reserve(&store, &clicked("duty:inc1"), t + 2);
    assert_ne!(theirs, handed);
    assert_eq!(
        launch(&store, theirs, &Evidence::default(), t + 3),
        DecisionMode::Owner
    );
    settle(&store, theirs, AttemptState::Verified, t + 4);
    // The owner asks while doppel's own runs.
    let joined = reserve(&store, &delegated("duty:inc2"), t);
    launch(&store, joined, &Evidence::default(), t + 1);
    assert_eq!(reserve(&store, &clicked("duty:inc2"), t + 2), joined);
    settle(&store, joined, AttemptState::Verified, t + 3);
    // The owner takes doppel's run over; it still finishes.
    let taken = reserve(&store, &delegated("duty:inc3"), t);
    launch(&store, taken, &Evidence::default(), t + 1);
    store
        .hold_for_owner(
            SLUG,
            &repo(),
            "duty:inc3",
            &[AttemptAction::Investigate],
            "you took it over",
            t + 2,
        )
        .unwrap();
    settle(&store, taken, AttemptState::Verified, t + 3);
    // The owner asks again after doppel's result: done before they asked.
    done_unasked(&store, "duty:inc4", t);
    reserve(&store, &clicked("duty:inc4"), t + 10);

    let r = week(&store);
    assert_eq!(counts(&r), [4, 1, 3, 3, 0, 0, 0], "{r:?}");
    assert_eq!(
        kinds(&r),
        [
            LinkKind::SteppedIn,
            LinkKind::SteppedIn,
            LinkKind::SteppedIn,
            LinkKind::Unasked,
        ]
    );
}

#[test]
fn a_reverted_merge_loses_its_credit() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let merge = ask(
        "card:fix1",
        AttemptAction::Merge,
        SourceKind::Look,
        Provenance::Automatic,
    );
    let id = reserve(&store, &merge, NOW - 3 * DAY_MS);
    let pr = Evidence {
        pr: Some(70),
        ..Evidence::default()
    };
    launch(&store, id, &pr, NOW - 3 * DAY_MS + 1);
    settle(&store, id, AttemptState::Verified, NOW - 3 * DAY_MS + 2);
    let merged = |number: u64, reverted_at: u64| MergedPr {
        number,
        url: format!("https://x/pull/{number}"),
        title: "Fix the flaky test".into(),
        at_ms: reverted_at - DAY_MS,
        fix: true,
        reverted: Some(Revert {
            at_ms: reverted_at,
            pr: None,
        }),
        ..MergedPr::default()
    };
    let ledger = Ledger {
        // Reverted in the week, and before it.
        merged: vec![merged(70, NOW - DAY_MS), merged(60, SINCE - 1)],
        ..Ledger::default()
    };
    let r = week_in(&store, &ledger, &[]);
    assert_eq!(counts(&r), [0, 0, 0, 0, 0, 0, 1], "{r:?}");
    assert_eq!(
        r.links,
        [ResultLink {
            attempt_id: None,
            project_slug: SLUG.into(),
            kind: LinkKind::Reverted,
            title: Some("#70 Fix the flaky test".into()),
            url: Some("https://x/pull/70".into()),
        }]
    );
    // Without the revert, the merge was doppel's verified result.
    assert_eq!(week(&store).verified, 1);
}

#[test]
fn jobs_are_named_from_their_card_or_duty() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    for subject in ["card:live", "card:gone", "duty:d1", "card:unknown"] {
        done_unasked(&store, subject, NOW - DAY_MS);
    }
    let ledger = Ledger {
        items: vec![DoppelItem {
            id: "live".into(),
            title: "Key the cache by tenant".into(),
            ..DoppelItem::default()
        }],
        // A card pruned from the ledger is still remembered.
        memory: vec![Reported {
            id: "gone".into(),
            title: "CI fails on main".into(),
            ..Reported::default()
        }],
        ..Ledger::default()
    };
    let duties = [Duty {
        id: "d1".into(),
        title: "Release 0.3.0".into(),
        ..Duty::default()
    }];
    let titles: Vec<Option<String>> = week_in(&store, &ledger, &duties)
        .links
        .into_iter()
        .map(|l| l.title)
        .collect();
    assert_eq!(
        titles,
        [
            Some("CI fails on main".to_string()),
            Some("Key the cache by tenant".to_string()),
            None,
            Some("Release 0.3.0".to_string()),
        ]
    );
}

#[test]
fn unobserved_time_counts_each_moment_once() {
    let gap = |from_ms, to_ms| RuntimeGap {
        id: 0,
        from_ms,
        to_ms,
    };
    let gaps = [
        gap(SINCE + 500, SINCE + 2_000),
        // Begins before the week: only its part in it.
        gap(SINCE - 100, SINCE + 1_000),
        // Before the week: nothing.
        gap(SINCE - 500, SINCE - 100),
        // Still open now: up to now.
        gap(NOW - 10, NOW + 50),
    ];
    assert_eq!(unobserved_ms(&gaps, SINCE, NOW), 2_000 + 10);
    assert_eq!(unobserved_ms(&[], SINCE, NOW), 0);
}
