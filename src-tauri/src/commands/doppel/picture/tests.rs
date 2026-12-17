//! The project picture and settling a duty by hand (plan 40, P4.6).

use super::*;
use raum_core::doppel::duty::{Anchor, NewDuty, Opened};
use raum_core::doppel::{Actor, DutyKind};

const SLUG: &str = "p";
const NOW: u64 = 1_796_000_000_000;
const HOUR: u64 = 60 * 60 * 1000;

fn service() -> (tempfile::TempDir, DoppelService) {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    (dir, svc)
}

fn new_duty(kind: DutyKind, subject: &str, actor: Actor, state: DutyState) -> NewDuty {
    NewDuty {
        kind,
        subject: subject.into(),
        title: format!("Duty {subject}"),
        state,
        next_actor: actor,
        step: "ci".into(),
        origin: Origin::ObservedByCode,
        ..NewDuty::default()
    }
}

fn open(store: &DoppelStore, new: NewDuty, at: u64) -> Duty {
    match store.open_duty(SLUG, new, at).unwrap() {
        Opened::New(d) => d,
        other => panic!("not opened: {other:?}"),
    }
}

#[test]
fn picture_orders_developer_first_then_due() {
    let (_dir, svc) = service();
    let store = svc.store();
    let agent = open(
        store,
        new_duty(DutyKind::Fix, "fix:a@1", Actor::Agent, DutyState::Open),
        NOW - 5 * HOUR,
    );
    let later_due = open(
        store,
        NewDuty {
            due_ms: Some(NOW + 9 * HOUR),
            ..new_duty(
                DutyKind::Verify,
                "verify:/w@a#e2e",
                Actor::Developer,
                DutyState::Blocked,
            )
        },
        NOW - 4 * HOUR,
    );
    let undated_old = open(
        store,
        new_duty(
            DutyKind::Verify,
            "verify:/w@a#lint",
            Actor::Developer,
            DutyState::Blocked,
        ),
        NOW - 3 * HOUR,
    );
    let soon_due = open(
        store,
        NewDuty {
            due_ms: Some(NOW + HOUR),
            ..new_duty(
                DutyKind::Verify,
                "verify:/w@a#cargo test",
                Actor::Developer,
                DutyState::Blocked,
            )
        },
        NOW - 2 * HOUR,
    );
    let doppel = open(
        store,
        new_duty(
            DutyKind::Verify,
            "verify:/w@b#e2e",
            Actor::Doppel,
            DutyState::Open,
        ),
        NOW - 6 * HOUR,
    );
    // Settled: one this week, one long ago (left out), one dropped today.
    let settled_old = open(
        store,
        new_duty(
            DutyKind::Verify,
            "verify:/w@c#e2e",
            Actor::Doppel,
            DutyState::Open,
        ),
        NOW - 20 * 24 * HOUR,
    );
    store
        .update_duty(SLUG, &settled_old.id, NOW - 10 * 24 * HOUR, |d| {
            d.state = DutyState::Done;
            true
        })
        .unwrap();
    let settled_week = open(
        store,
        new_duty(
            DutyKind::Verify,
            "verify:/w@d#e2e",
            Actor::Doppel,
            DutyState::Open,
        ),
        NOW - 3 * 24 * HOUR,
    );
    store
        .update_duty(SLUG, &settled_week.id, NOW - 2 * 24 * HOUR, |d| {
            d.state = DutyState::Done;
            d.result = Some("CI ran e2e on abc1234: ci passed.".into());
            true
        })
        .unwrap();
    let dropped_today = open(
        store,
        new_duty(DutyKind::Fix, "fix:b@1", Actor::Agent, DutyState::Open),
        NOW - 3 * HOUR,
    );
    store
        .update_duty(SLUG, &dropped_today.id, NOW - HOUR, |d| {
            d.state = DutyState::Dropped;
            true
        })
        .unwrap();

    let mut ledger = Ledger::default();
    ledger.checked_at_ms.insert("ci".into(), NOW - 60_000);
    ledger
        .blind
        .insert("deployments".into(), "rate limited".into());
    let duties = store.duties(SLUG, DutyFilter::All);
    let p = picture(
        SLUG,
        &ledger,
        &DoppelConfig::default(),
        &duties,
        NOW,
        0,
        Vec::new(),
    );
    let ids = |v: &[DutyView]| v.iter().map(|d| d.id.clone()).collect::<Vec<_>>();
    assert_eq!(
        ids(&p.owed),
        [
            soon_due.id.clone(),
            later_due.id.clone(),
            undated_old.id.clone(),
            doppel.id.clone(),
            agent.id.clone(),
        ],
        "the developer's first, by date, then the oldest"
    );
    assert_eq!(
        ids(&p.settled),
        [dropped_today.id.clone(), settled_week.id.clone()],
        "this week's, newest first"
    );
    assert_eq!(p.checked_at_ms.get("ci"), Some(&(NOW - 60_000)));
    assert_eq!(p.blind.len(), 1);
    // A live check offers its two ⋯ entries; a settled one none.
    assert_eq!(p.owed[0].actions, vec![ACTION_DONE, ACTION_DROP]);
    assert!(p.settled[0].actions.is_empty());
    let json = serde_json::to_value(&p).unwrap();
    for key in ["projectSlug", "owed", "settled", "checkedAtMs", "blind"] {
        assert!(json.get(key).is_some(), "{key}");
    }
    assert_eq!(json["owed"][0]["nextActor"], "developer");
}

#[test]
fn a_condition_is_checked_when_a_watch_last_covered_it() {
    let (_dir, svc) = service();
    let store = svc.store();
    let failing = open(
        store,
        NewDuty {
            observed_at_ms: NOW - HOUR,
            created_at_ms: Some(NOW - 30 * HOUR),
            anchor: Anchor {
                keys: vec!["ci:build".into()],
                ..Anchor::default()
            },
            ..new_duty(
                DutyKind::Condition,
                "ci:build",
                Actor::Developer,
                DutyState::Open,
            )
        },
        NOW - 2 * HOUR,
    );
    let views = duty_views(&store.duties(SLUG, DutyFilter::Live));
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].id, failing.id);
    assert!(views[0].standing);
    assert_eq!(
        views[0].checked_at_ms,
        NOW - HOUR,
        "the last covering answer"
    );
    assert_eq!(views[0].created_at_ms, NOW - 30 * HOUR, "failing since");
    assert!(views[0].covered_by.is_none());
}

#[test]
fn settle_refuses_action_not_offered() {
    let (_dir, svc) = service();
    let store = svc.store();
    let condition = open(
        store,
        new_duty(
            DutyKind::Condition,
            "ci:build",
            Actor::Developer,
            DutyState::Open,
        ),
        NOW,
    );
    for how in [ACTION_DONE, ACTION_DROP] {
        assert_eq!(
            settle(store, SLUG, &condition.id, how, NOW + 1),
            Err("A failure closes when it is no longer reported.".to_string())
        );
    }
    assert_eq!(
        store.duties(SLUG, DutyFilter::Live)[0].state,
        DutyState::Open,
        "untouched"
    );

    // A publish duty (plan 70, held for the developer's Allow) offers no
    // actions: only its own answer settles it.
    let publish: Duty = serde_json::from_value(serde_json::json!({
        "id": "d0000000001",
        "kind": "publish",
        "subject": "publish:ab12cd@abc",
        "state": "waiting",
        "nextActor": "developer",
    }))
    .unwrap();
    assert_eq!(publish.kind, DutyKind::Publish);
    assert!(refusal(&publish, ACTION_DONE).is_some());
    assert!(refusal(&publish, ACTION_DROP).is_some());

    // A verify duty offers both, but nothing else is taken.
    let check = open(
        store,
        new_duty(
            DutyKind::Verify,
            "verify:/w@a#e2e",
            Actor::Doppel,
            DutyState::Open,
        ),
        NOW,
    );
    assert_eq!(
        settle(store, SLUG, &check.id, "investigate", NOW + 1),
        Err("That is not offered here.".to_string())
    );
    assert_eq!(
        settle(store, SLUG, "d9999999999", ACTION_DONE, NOW + 1),
        Err("doppel no longer has that.".to_string())
    );
    // Settled once, it offers nothing more.
    settle(store, SLUG, &check.id, ACTION_DONE, NOW + 1).unwrap();
    assert_eq!(
        settle(store, SLUG, &check.id, ACTION_DROP, NOW + 2),
        Err("This is already settled.".to_string())
    );
}

#[test]
fn settle_drop_records_developer_click() {
    let (_dir, svc) = service();
    let store = svc.store();
    let fix = open(
        store,
        new_duty(
            DutyKind::Fix,
            "fix:ab12cd@5",
            Actor::Developer,
            DutyState::Blocked,
        ),
        NOW,
    );
    let dropped = settle(store, SLUG, &fix.id, ACTION_DROP, NOW + 10).unwrap();
    assert_eq!(dropped.state, DutyState::Dropped);
    assert_eq!(
        dropped.result.as_deref(),
        Some("You said it is not needed.")
    );
    assert_eq!(dropped.origin, Origin::DeveloperClick);
    assert_eq!(dropped.closed_at_ms, Some(NOW + 10));
    let last = dropped.evidence.last().unwrap();
    assert_eq!(last.source, EvidenceSource::Developer);
    assert_eq!(last.at_ms, NOW + 10);
    assert_eq!(
        store.duties(SLUG, DutyFilter::All)[0],
        dropped,
        "what was returned is what was stored"
    );

    let check = open(
        store,
        new_duty(
            DutyKind::Verify,
            "verify:/w@a#e2e",
            Actor::Doppel,
            DutyState::Open,
        ),
        NOW,
    );
    let done = settle(store, SLUG, &check.id, ACTION_DONE, NOW + 20).unwrap();
    assert_eq!(done.state, DutyState::Done);
    assert_eq!(done.result.as_deref(), Some("You marked it done."));
    assert_eq!(done.origin, Origin::DeveloperClick);

    // doppel never closes an issue: the line says it is theirs to close.
    let issue = open(
        store,
        new_duty(
            DutyKind::Respond,
            "issue:12",
            Actor::Doppel,
            DutyState::Open,
        ),
        NOW,
    );
    let declined = settle(store, SLUG, &issue.id, ACTION_DROP, NOW + 30).unwrap();
    assert_eq!(
        declined.result.as_deref(),
        Some("You said it is not needed. Close it on GitHub when you like.")
    );
}
