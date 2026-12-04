use std::cell::RefCell;

use super::*;
use crate::doppel::duty::condition::sync_conditions;
use crate::doppel::duty::{Anchor, NewDuty, Opened, backoff_ms};
use crate::doppel::model::FactState;
use crate::doppel::origin::Origin;
use crate::doppel::{WATCH_CI, WATCH_SECURITY_ALERTS};

const NOW: u64 = 1_796_000_000_000;
const MINUTE: u64 = 60 * 1000;

fn store() -> (tempfile::TempDir, DoppelStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    (dir, store)
}

fn open(store: &DoppelStore, kind: DutyKind, subject: &str, keys: &[&str], at: u64) -> Duty {
    let new = NewDuty {
        kind,
        subject: subject.into(),
        title: format!("Check {subject}"),
        next_actor: Actor::Doppel,
        step: "waiting".into(),
        origin: Origin::ObservedByCode,
        anchor: Anchor {
            keys: keys.iter().map(|k| (*k).to_string()).collect(),
            ..Anchor::default()
        },
        ..NewDuty::default()
    };
    match store.open_duty("p", new, at).unwrap() {
        Opened::New(d) => d,
        other => panic!("expected a new duty, got {other:?}"),
    }
}

fn seen(at: u64) -> Seen {
    Seen {
        now_ms: at,
        ..Seen::default()
    }
}

fn get(store: &DoppelStore, id: &str) -> Duty {
    store
        .duties("p", DutyFilter::All)
        .into_iter()
        .find(|d| d.id == id)
        .unwrap()
}

/// Steps with `step`, and the ids it stepped, in order.
fn stepped(
    store: &DoppelStore,
    seen: &Seen,
    step: &dyn Fn(&Duty) -> Step,
) -> (Vec<String>, Vec<Tell>) {
    let ids = RefCell::new(Vec::new());
    let tells = advance_with(store, "p", &Ledger::default(), seen, &|d, _, _| {
        ids.borrow_mut().push(d.id.clone());
        step(d)
    })
    .unwrap();
    (ids.into_inner(), tells)
}

fn answer(watch: &str, complete: bool, judged: &[&str], failing: &[&str]) -> WatchAnswer {
    WatchAnswer {
        watch: watch.into(),
        complete,
        judged: judged.iter().map(|k| (*k).to_string()).collect(),
        failing: failing.iter().map(|k| (*k).to_string()).collect(),
    }
}

fn keys(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|k| (*k).to_string()).collect()
}

fn fact(ledger: &mut Ledger, key: &str, first_seen: u64) {
    ledger.facts.insert(
        key.into(),
        FactState {
            digest: "d".into(),
            first_seen_ms: first_seen,
            since_ms: first_seen,
            summary: format!("{key} is failing"),
        },
    );
}

#[test]
fn outcomes_pass_only_what_a_covering_answer_left_out() {
    let wanted = keys(&["ci:build", "ci:lint", "deployments:prod", "audit:npm"]);
    let answers = [
        answer(WATCH_CI, true, &[], &["ci:lint"]),
        // Blind or not polled: no answer at all for deployments; audit ran
        // but judged nothing.
        answer("audit", false, &[], &[]),
    ];
    let out = outcomes(&answers, &[], &wanted, NOW);
    assert_eq!(
        out.get("ci:build"),
        Some(&Outcome {
            at_ms: NOW,
            failing: false
        })
    );
    assert!(out["ci:lint"].failing);
    assert!(!out.contains_key("deployments:prod"));
    assert!(!out.contains_key("audit:npm"));
    // A key nobody wants is not answered as passing.
    assert!(!out.contains_key("ci:docs"));
}

#[test]
fn judged_key_closes_only_that_key() {
    let wanted = keys(&["ci:build", "ci:nightly"]);
    let out = outcomes(
        &[answer(WATCH_CI, false, &["ci:build"], &[])],
        &[],
        &wanted,
        NOW,
    );
    assert!(!out["ci:build"].failing);
    assert!(
        !out.contains_key("ci:nightly"),
        "not in the window: unknown"
    );
}

#[test]
fn probes_answer_only_when_they_ran() {
    let out = outcomes(
        &[],
        &[
            ("up".into(), Some(0)),
            ("db".into(), Some(2)),
            ("dns".into(), None),
        ],
        &BTreeSet::new(),
        NOW,
    );
    assert!(!out["operations:up"].failing);
    assert!(out["operations:db"].failing);
    assert!(out["operations:dns"].failing, "killed by a signal");
    assert!(!out.contains_key("operations:cache"));
}

#[test]
fn capped_watch_absence_is_not_evidence() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    let highs: Vec<String> = (1..=8).map(|n| format!("security_alerts:{n}")).collect();
    for key in &highs {
        fact(&mut ledger, key, NOW - MINUTE);
    }
    let first: Vec<&str> = highs.iter().map(String::as_str).collect();
    let out = outcomes(
        &[answer(WATCH_SECURITY_ALERTS, true, &[], &first)],
        &[],
        &BTreeSet::new(),
        NOW,
    );
    sync_conditions(&store, "p", &ledger, &out, &|_| false, NOW).unwrap();
    assert_eq!(store.duties("p", DutyFilter::Live).len(), 8);

    // Three critical alerts arrive: the poll keeps eight, so three highs are
    // dropped past the cap. A capped poll is judged on what it returned.
    let returned = [
        "security_alerts:9",
        "security_alerts:10",
        "security_alerts:11",
        "security_alerts:1",
        "security_alerts:2",
        "security_alerts:3",
        "security_alerts:4",
        "security_alerts:5",
        "security_alerts:lower",
    ];
    let wanted = wanted(&store.duties("p", DutyFilter::Live));
    let out = outcomes(
        &[answer(WATCH_SECURITY_ALERTS, false, &returned, &returned)],
        &[],
        &wanted,
        NOW + MINUTE,
    );
    for n in 6..=8 {
        assert!(!out.contains_key(&format!("security_alerts:{n}")));
    }
    sync_conditions(&store, "p", &ledger, &out, &|_| false, NOW + MINUTE).unwrap();
    let live = store.duties("p", DutyFilter::Live);
    assert_eq!(live.len(), 11, "the three dropped highs stay open");
    for n in 6..=8 {
        assert!(
            live.iter()
                .any(|d| d.subject == format!("security_alerts:{n}"))
        );
    }
    assert!(!live.iter().any(|d| d.subject == "security_alerts:lower"));
}

#[test]
fn acceptance_ci_build_condition_lifecycle() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    fact(&mut ledger, "ci:build", NOW - 60 * MINUTE);
    let beat = |ledger: &Ledger, answers: &[WatchAnswer], at: u64| {
        let wanted = wanted(&store.duties("p", DutyFilter::Live));
        let out = outcomes(answers, &[], &wanted, at);
        sync_conditions(&store, "p", ledger, &out, &|_| false, at).unwrap();
        advance(
            &store,
            "p",
            ledger,
            &Seen {
                now_ms: at,
                outcomes: out,
                ..Seen::default()
            },
        )
        .unwrap()
    };
    let tells = beat(&ledger, &[answer(WATCH_CI, true, &[], &["ci:build"])], NOW);
    assert!(tells.is_empty(), "a condition never posts");
    let live = store.duties("p", DutyFilter::Live);
    assert_eq!(live.len(), 1);
    let id = live[0].id.clone();

    // Three failed looks reset the digests: the key leaves the facts, and
    // the ci watch was blind this beat.
    ledger.facts.clear();
    beat(&ledger, &[], NOW + MINUTE);
    assert_eq!(get(&store, &id).state, DutyState::Open);

    // ci answered completely without it.
    beat(
        &ledger,
        &[answer(WATCH_CI, true, &[], &[])],
        NOW + 2 * MINUTE,
    );
    let done = get(&store, &id);
    assert_eq!(done.state, DutyState::Done);
    assert_eq!(done.evidence.last().unwrap().at_ms, NOW + 2 * MINUTE);
}

#[test]
fn unchanged_duties_take_turns() {
    let (_dir, store) = store();
    for n in 0..12 {
        open(&store, DutyKind::Verify, &format!("v{n:02}"), &[], NOW + n);
    }
    let (first, _) = stepped(&store, &seen(NOW + MINUTE), &|_| Step::Stay);
    assert_eq!(first.len(), MAX_DUTY_STEPS_PER_BEAT);
    let (second, _) = stepped(&store, &seen(NOW + MINUTE + POLL_MS), &|_| Step::Stay);
    let rest: Vec<String> = store
        .duties("p", DutyFilter::Live)
        .into_iter()
        .map(|d| d.id)
        .filter(|id| !first.contains(id))
        .collect();
    assert_eq!(rest.len(), 4);
    assert_eq!(second[..4], rest[..], "the ones not yet stepped go first");
}

#[test]
fn stay_sets_next_poll() {
    let (_dir, store) = store();
    let duty = open(&store, DutyKind::Verify, "v", &[], NOW);
    let (ids, tells) = stepped(&store, &seen(NOW + MINUTE), &|_| Step::Stay);
    assert_eq!(ids, vec![duty.id.clone()]);
    assert!(tells.is_empty());
    assert_eq!(
        get(&store, &duty.id).retry_at_ms,
        Some(NOW + MINUTE + POLL_MS)
    );
    // Not due again before then.
    let (ids, _) = stepped(&store, &seen(NOW + 2 * MINUTE), &|_| Step::Stay);
    assert!(ids.is_empty());
}

#[test]
fn answer_for_its_key_steps_duty_before_its_poll_time() {
    let (_dir, store) = store();
    let waiting = open(&store, DutyKind::Fix, "f", &["ci:build"], NOW);
    let other = open(&store, DutyKind::Fix, "g", &["ci:lint"], NOW);
    stepped(&store, &seen(NOW), &|_| Step::Stay);
    let mut beat = seen(NOW + MINUTE);
    beat.outcomes.insert(
        "ci:build".into(),
        Outcome {
            at_ms: NOW + MINUTE,
            failing: false,
        },
    );
    let (ids, _) = stepped(&store, &beat, &|_| Step::Stay);
    assert_eq!(ids, vec![waiting.id]);
    assert!(!ids.contains(&other.id));
}

#[test]
fn advance_caps_steps_per_beat() {
    let (_dir, store) = store();
    for n in 0..10 {
        open(&store, DutyKind::Verify, &format!("v{n}"), &[], NOW);
    }
    let (ids, _) = stepped(&store, &seen(NOW), &|_| Step::Stay);
    assert_eq!(ids.len(), MAX_DUTY_STEPS_PER_BEAT);
}

#[test]
fn conditions_and_unknown_kinds_are_not_stepped() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    fact(&mut ledger, "ci:build", NOW);
    sync_conditions(&store, "p", &ledger, &BTreeMap::new(), &|_| false, NOW).unwrap();
    let (ids, _) = stepped(&store, &seen(NOW), &|_| Step::Stay);
    assert!(ids.is_empty());
}

#[test]
fn blind_step_backs_off_then_blocks_after_a_day() {
    let (_dir, store) = store();
    let duty = open(&store, DutyKind::Verify, "v", &[], NOW);
    let blind = |_: &Duty| Step::Blind("gh is not signed in.".into());
    let (_, tells) = stepped(&store, &seen(NOW), &blind);
    assert!(tells.is_empty());
    let after = get(&store, &duty.id);
    assert_eq!(after.attempts, 1);
    assert_eq!(after.retry_at_ms, Some(NOW + backoff_ms(1)));
    assert_eq!(after.state, DutyState::Open);

    let later = NOW + GIVE_UP_MS;
    let (_, tells) = stepped(&store, &seen(later), &blind);
    let after = get(&store, &duty.id);
    assert_eq!(after.state, DutyState::Blocked);
    assert_eq!(after.next_actor, Actor::Developer);
    assert_eq!(
        after.result.as_deref(),
        Some("doppel could not see a result: gh is not signed in.")
    );
    assert_eq!(tells.len(), 1);
    assert!(!tells[0].urgent);
    assert_eq!(tells[0].duty_id, duty.id);

    // Still blind: no second tell, never done.
    let (_, tells) = stepped(&store, &seen(later + backoff_ms(3)), &blind);
    assert!(tells.is_empty());
    assert_eq!(get(&store, &duty.id).state, DutyState::Blocked);
}

#[test]
fn step_to_writes_the_next_state_and_tells_when_blocked() {
    let (_dir, store) = store();
    let duty = open(&store, DutyKind::Verify, "v", &[], NOW);
    let (_, tells) = stepped(&store, &seen(NOW), &|d| {
        let mut next = d.clone();
        next.state = DutyState::Blocked;
        next.next_actor = Actor::Developer;
        next.result = Some("No CI workflow is known to run e2e.".into());
        Step::To(Box::new(next))
    });
    assert_eq!(tells.len(), 1);
    assert_eq!(
        tells[0].text,
        "Check v. No CI workflow is known to run e2e."
    );
    let after = get(&store, &duty.id);
    assert_eq!(after.retry_at_ms, Some(NOW + POLL_MS), "never every beat");
}

#[test]
fn advance_takes_due_from_situation_once() {
    let (_dir, store) = store();
    let undated = open(&store, DutyKind::Verify, "issue:12", &[], NOW);
    let dated = open(&store, DutyKind::Verify, "issue:13", &[], NOW);
    store
        .update_duty("p", &dated.id, NOW, |d| {
            d.due_ms = Some(NOW + 9 * DAY);
            true
        })
        .unwrap();
    let mut beat = seen(NOW + MINUTE);
    beat.due_for.insert("issue:12".into(), NOW + 2 * HOUR);
    beat.due_for.insert("issue:13".into(), NOW + 3 * HOUR);
    let (_, tells) = stepped(&store, &beat, &|_| Step::Stay);
    assert_eq!(get(&store, &undated.id).due_ms, Some(NOW + 2 * HOUR));
    assert_eq!(get(&store, &dated.id).due_ms, Some(NOW + 9 * DAY));
    // Within the horizon: one urgent tell, marked.
    assert_eq!(tells.len(), 1);
    assert!(tells[0].urgent);
    assert_eq!(get(&store, &undated.id).notified_at_ms, Some(NOW + MINUTE));
    // A later date in the situation does not move it, and it tells once.
    beat.now_ms = NOW + 2 * MINUTE;
    beat.due_for.insert("issue:12".into(), NOW + 5 * DAY);
    let (_, tells) = stepped(&store, &beat, &|_| Step::Stay);
    assert!(tells.is_empty());
    assert_eq!(get(&store, &undated.id).due_ms, Some(NOW + 2 * HOUR));
}

const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

#[test]
fn reads_and_pairs_are_empty_until_the_kinds_ask() {
    let (_dir, store) = store();
    open(&store, DutyKind::Verify, "v", &[], NOW);
    open(&store, DutyKind::Fix, "f", &[], NOW);
    assert!(reads(&store, "p", &Ledger::default(), &BTreeMap::new(), NOW).is_empty());
    assert!(pairs_to_check(&store, "p", &BTreeMap::new()).is_empty());
}
