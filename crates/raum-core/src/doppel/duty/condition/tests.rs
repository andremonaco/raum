use super::*;
use crate::doppel::duty::Duty;
use crate::doppel::knowledge::{Probe, ProbeStatus};
use crate::doppel::model::{DoppelItem, FactState};

const NOW: u64 = 1_796_000_000_000;
const MINUTE: u64 = 60 * 1000;

fn store() -> (tempfile::TempDir, DoppelStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    (dir, store)
}

fn failing(ledger: &mut Ledger, key: &str, first_seen: u64) {
    ledger.facts.insert(
        key.into(),
        FactState {
            digest: "d".into(),
            first_seen_ms: first_seen,
            since_ms: first_seen,
            summary: format!("workflow `{key}` is failing on `main`"),
        },
    );
}

fn answered(key: &str, failing: bool, at: u64) -> BTreeMap<String, Outcome> {
    BTreeMap::from([(key.to_string(), Outcome { at_ms: at, failing })])
}

fn sync(store: &DoppelStore, ledger: &Ledger, outcomes: &BTreeMap<String, Outcome>, at: u64) {
    sync_conditions(store, "p", ledger, outcomes, &|_| false, at).unwrap();
}

fn live(store: &DoppelStore) -> Vec<Duty> {
    store.duties("p", DutyFilter::Live)
}

fn all(store: &DoppelStore) -> Vec<Duty> {
    store.duties("p", DutyFilter::All)
}

fn probe(id: &str, last_exit: Option<i32>) -> Probe {
    Probe {
        id: id.into(),
        command: "curl -fsS https://example.test/health".into(),
        purpose: "the API answers".into(),
        status: ProbeStatus::Allowed,
        last_run_ms: NOW,
        last_exit,
        ..Probe::default()
    }
}

#[test]
fn failing_fact_opens_one_condition() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    failing(&mut ledger, "ci:build", NOW - MINUTE);
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    sync(
        &store,
        &ledger,
        &answered("ci:build", true, NOW + MINUTE),
        NOW + MINUTE,
    );
    let live = live(&store);
    assert_eq!(live.len(), 1);
    let duty = &live[0];
    assert_eq!(duty.kind, DutyKind::Condition);
    assert_eq!(duty.subject, "ci:build");
    assert_eq!(duty.step, "failing");
    assert_eq!(duty.title, "workflow `ci:build` is failing on `main`");
    assert_eq!(duty.origin, Origin::ObservedByCode);
    assert_eq!(duty.next_actor, Actor::Developer);
    assert_eq!(duty.evidence[0].source, EvidenceSource::Watch);
}

#[test]
fn backfill_uses_first_seen() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    failing(
        &mut ledger,
        "deployments:production",
        NOW - 3 * 24 * 60 * MINUTE,
    );
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    assert_eq!(live(&store)[0].created_at_ms, NOW - 3 * 24 * 60 * MINUTE);
}

#[test]
fn covering_answer_closes_condition_with_dated_evidence() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    failing(&mut ledger, "ci:build", NOW - MINUTE);
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    ledger.facts.clear();
    let at = NOW + 7 * MINUTE;
    sync(&store, &ledger, &answered("ci:build", false, at), at);
    assert!(live(&store).is_empty());
    let done = &all(&store)[0];
    assert_eq!(done.state, DutyState::Done);
    assert_eq!(done.result.as_deref(), Some("No longer reported."));
    assert_eq!(done.closed_at_ms, Some(at));
    let evidence = done.evidence.last().unwrap();
    assert_eq!(evidence.at_ms, at);
    assert_eq!(evidence.text, "ci answered without it");
}

#[test]
fn unread_watch_keeps_condition_open() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    failing(&mut ledger, "ci:build", NOW - MINUTE);
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    // Blind, or not polled: no outcome for the key.
    sync(&store, &ledger, &BTreeMap::new(), NOW + MINUTE);
    let other = answered("ci:lint", false, NOW + 2 * MINUTE);
    sync(&store, &ledger, &other, NOW + 2 * MINUTE);
    assert_eq!(live(&store).len(), 1);
}

#[test]
fn fact_removed_after_failed_looks_keeps_condition_open() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    failing(&mut ledger, "ci:build", NOW - MINUTE);
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    ledger.facts.remove("ci:build");
    sync(&store, &ledger, &BTreeMap::new(), NOW + MINUTE);
    assert_eq!(live(&store).len(), 1);
    assert_eq!(live(&store)[0].state, DutyState::Open);
}

#[test]
fn recurrence_after_clear_opens_new_condition() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    failing(&mut ledger, "ci:build", NOW - MINUTE);
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    let first = live(&store)[0].id.clone();
    ledger.facts.clear();
    sync(
        &store,
        &ledger,
        &answered("ci:build", false, NOW + MINUTE),
        NOW + MINUTE,
    );
    failing(&mut ledger, "ci:build", NOW + 9 * MINUTE);
    sync(
        &store,
        &ledger,
        &answered("ci:build", true, NOW + 9 * MINUTE),
        NOW + 9 * MINUTE,
    );
    let live = live(&store);
    assert_eq!(live.len(), 1);
    assert_ne!(live[0].id, first);
    assert_eq!(live[0].follows.as_deref(), Some(first.as_str()));
    assert_eq!(all(&store).len(), 2);
}

#[test]
fn muted_watch_drops_condition() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    failing(&mut ledger, "ci:build", NOW - MINUTE);
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    sync_conditions(
        &store,
        "p",
        &ledger,
        &BTreeMap::new(),
        &|w| w == "ci",
        NOW + MINUTE,
    )
    .unwrap();
    assert!(live(&store).is_empty());
    let dropped = &all(&store)[0];
    assert_eq!(dropped.state, DutyState::Dropped);
    assert_eq!(
        dropped.result.as_deref(),
        Some("The check was switched off.")
    );
    // Still muted: nothing reopens while the fact stays.
    sync_conditions(
        &store,
        "p",
        &ledger,
        &BTreeMap::new(),
        &|w| w == "ci",
        NOW + 2 * MINUTE,
    )
    .unwrap();
    assert_eq!(all(&store).len(), 1);
}

#[test]
fn failing_probe_opens_and_passing_probe_closes() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    ledger.knowledge.probes.push(probe("api", Some(7)));
    sync(&store, &ledger, &answered("operations:api", true, NOW), NOW);
    let live_now = live(&store);
    assert_eq!(live_now.len(), 1);
    assert_eq!(live_now[0].title, "Health check failing: the API answers");
    assert_eq!(live_now[0].evidence[0].source, EvidenceSource::Probe);
    // It did not run this beat: still open.
    sync(&store, &ledger, &BTreeMap::new(), NOW + MINUTE);
    assert_eq!(live(&store).len(), 1);
    // It ran and exited 0.
    ledger.knowledge.probes[0].last_exit = Some(0);
    sync(
        &store,
        &ledger,
        &answered("operations:api", false, NOW + 2 * MINUTE),
        NOW + 2 * MINUTE,
    );
    assert!(live(&store).is_empty());
    assert_eq!(all(&store)[0].state, DutyState::Done);
}

#[test]
fn probe_no_longer_allowed_drops_its_condition() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    ledger.knowledge.probes.push(probe("api", Some(7)));
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    assert_eq!(live(&store).len(), 1);
    ledger.knowledge.probes[0].status = ProbeStatus::Denied;
    sync(&store, &ledger, &BTreeMap::new(), NOW + MINUTE);
    assert_eq!(all(&store)[0].state, DutyState::Dropped);
}

#[test]
fn aggregates_and_low_alerts_open_nothing() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    for key in [
        "security_alerts:lower",
        "issues:open",
        "pull_requests:review:31",
        "dependabot_prs:12",
        "mywatch:changed",
        "ci:open",
    ] {
        failing(&mut ledger, key, NOW);
    }
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    assert!(all(&store).is_empty());
}

#[test]
fn condition_keys_table() {
    for (key, condition) in [
        ("ci:build", true),
        ("deployments:production", true),
        ("audit:cargo:RUSTSEC-2024-1:time", true),
        ("audit:npm", true),
        ("operations:api", true),
        ("security_alerts:42", true),
        ("security_alerts:lower", false),
        ("security_alerts:", false),
        ("issues:open", false),
        ("ci:open", false),
        ("pull_requests:changes:40", false),
        ("dependabot_prs:3", false),
        ("sessions:x", false),
        ("ci", false),
    ] {
        assert_eq!(is_condition_key(key), condition, "{key}");
    }
}

#[test]
fn condition_owner_is_agent_while_claimed() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    failing(&mut ledger, "ci:build", NOW - MINUTE);
    ledger.items.push(DoppelItem {
        id: "i1".into(),
        status: ItemStatus::Claimed,
        sources: vec!["ci:build".into()],
        ..DoppelItem::default()
    });
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    assert_eq!(live(&store)[0].next_actor, Actor::Agent);
    ledger.items[0].status = ItemStatus::Open;
    sync(&store, &ledger, &BTreeMap::new(), NOW + MINUTE);
    let duty = &live(&store)[0];
    assert_eq!(duty.next_actor, Actor::Developer);
    assert_eq!(duty.actor_since_ms, NOW + MINUTE);
}

#[test]
fn condition_owner_is_agent_while_a_fix_waits_for_it() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    failing(&mut ledger, "ci:build", NOW - MINUTE);
    store
        .open_duty(
            "p",
            NewDuty {
                kind: DutyKind::Fix,
                subject: "fix:i1".into(),
                anchor: Anchor {
                    keys: vec!["ci:build".into()],
                    ..Anchor::default()
                },
                ..NewDuty::default()
            },
            NOW,
        )
        .unwrap();
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    let condition = live(&store)
        .into_iter()
        .find(|d| d.kind == DutyKind::Condition)
        .unwrap();
    assert_eq!(condition.next_actor, Actor::Agent);
}

#[test]
fn condition_outlives_resolved_card() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    failing(&mut ledger, "ci:build", NOW - MINUTE);
    ledger.items.push(DoppelItem {
        id: "i1".into(),
        status: ItemStatus::Done,
        sources: vec!["ci:build".into()],
        ..DoppelItem::default()
    });
    sync(&store, &ledger, &BTreeMap::new(), NOW);
    ledger.items[0].status = ItemStatus::Dismissed;
    sync(&store, &ledger, &BTreeMap::new(), NOW + MINUTE);
    assert_eq!(live(&store).len(), 1);
}

#[test]
fn seen_again_rewrites_at_most_every_five_minutes() {
    let (_dir, store) = store();
    let mut ledger = Ledger::default();
    failing(&mut ledger, "ci:build", NOW - MINUTE);
    sync(&store, &ledger, &answered("ci:build", true, NOW), NOW);
    let opened = live(&store)[0].clone();
    assert_eq!(opened.observed_at_ms, NOW);
    sync(
        &store,
        &ledger,
        &answered("ci:build", true, NOW + MINUTE),
        NOW + MINUTE,
    );
    let same = live(&store)[0].clone();
    assert_eq!(same.updated_at_ms, opened.updated_at_ms, "not rewritten");
    assert_eq!(same.observed_at_ms, NOW);
    let later = NOW + 6 * MINUTE;
    sync(&store, &ledger, &answered("ci:build", true, later), later);
    assert_eq!(live(&store)[0].observed_at_ms, later);
}
