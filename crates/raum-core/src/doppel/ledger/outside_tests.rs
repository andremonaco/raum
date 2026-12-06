//! A run that read outside text can only add cards, and no run changes or
//! closes a card made from outside text (plan 70 §3.2, A2).

use std::collections::BTreeSet;

use super::*;
use crate::doppel::{WATCH_CI, WATCH_ISSUES, WATCH_SESSIONS};

fn ops(list: Vec<DoppelOp>) -> DoppelOps {
    DoppelOps {
        ops: list,
        ..DoppelOps::default()
    }
}

fn add(title: &str, sources: &[&str]) -> DoppelOp {
    DoppelOp {
        op: "add".into(),
        title: Some(title.into()),
        why: Some("A user reports a crash on save.".into()),
        kind: Some("risk".into()),
        evidence: Some(vec!["\"it crashes when I save\"".into()]),
        prompt: Some("Find why saving crashes.".into()),
        watch: Some(WATCH_CI.into()),
        sources: Some(sources.iter().map(|s| (*s).to_string()).collect()),
        ..DoppelOp::default()
    }
}

fn op(kind: &str, id: &str) -> DoppelOp {
    DoppelOp {
        op: kind.into(),
        id: Some(id.into()),
        note: Some("checked src/save.rs:10".into()),
        mode: Some("fix".into()),
        session: Some("raum-claude-1".into()),
        kind: Some("note".into()),
        prompt: Some("kubectl get pods -n prod".into()),
        ..DoppelOp::default()
    }
}

fn shown(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|k| (*k).to_string()).collect()
}

/// A ledger with one card from an issue and one from CI.
fn ledger() -> (Ledger, String, String) {
    let mut l = Ledger::default();
    let r = l.apply_outside_ops(
        &ops(vec![add("Saving crashes", &["issues:42"])]),
        &shown(&["issues:42"]),
        LedgerLimits::default(),
        1,
    );
    let outside = r.added_ids[0].clone();
    let r = l.apply_ops(
        &ops(vec![DoppelOp {
            watch: Some(WATCH_CI.into()),
            ..add("CI is red on main", &["ci:main"])
        }]),
        LedgerLimits::default(),
        2,
    );
    let clean = r.added_ids[0].clone();
    (l, outside, clean)
}

#[test]
fn outside_ops_apply_only_adds() {
    let (mut l, outside, clean) = ledger();
    let before = l.clone();
    let mut refused = Vec::new();
    for kind in [
        "resolve", "retire", "reopen", "claim", "escalate", "snooze", "know", "forget", "probe",
        "lesson", "unlesson", "rule", "entry",
    ] {
        refused.push(op(kind, &outside));
        refused.push(op(kind, &clean));
    }
    let n = refused.len();
    let r = l.apply_outside_ops(
        &ops(refused),
        &shown(&["issues:42"]),
        LedgerLimits::default(),
        5,
    );
    assert_eq!(r.rejected as usize, n);
    assert_eq!(r.added, 0);
    assert!(
        r.outcomes.iter().all(|o| o.result == Err(Refusal::NotHere)),
        "{:?}",
        r.outcomes
    );
    assert_eq!(l, before);
}

#[test]
fn an_outside_add_must_cite_only_shown_sources() {
    let mut l = Ledger::default();
    let seen = shown(&["issues:42", "issues:43"]);
    let none = DoppelOp {
        sources: None,
        ..add("Saving crashes", &[])
    };
    let empty = add("Saving crashes", &[" "]);
    let unshown = add("Saving crashes", &["issues:42", "issues:99"]);
    let r = l.apply_outside_ops(
        &ops(vec![none, empty, unshown]),
        &seen,
        LedgerLimits::default(),
        1,
    );
    let results: Vec<_> = r.outcomes.iter().map(|o| o.result.clone()).collect();
    assert_eq!(
        results,
        [
            Err(Refusal::Invalid),
            Err(Refusal::Invalid),
            Err(Refusal::NotFound)
        ]
    );
    assert!(l.items.is_empty());

    let r = l.apply_outside_ops(
        &ops(vec![add("Saving crashes", &["issues:42", "issues:43"])]),
        &seen,
        LedgerLimits::default(),
        2,
    );
    assert_eq!(r.added, 1);
    assert_eq!(l.items[0].sources, ["issues:42", "issues:43"]);
}

#[test]
fn an_outside_add_never_merges_into_an_existing_card() {
    let (mut l, outside, _) = ledger();
    let card = l.items.iter().find(|i| i.id == outside).cloned().unwrap();
    // The same report again, reworded: dropped, the card untouched.
    let r = l.apply_outside_ops(
        &ops(vec![DoppelOp {
            why: Some("Now with a stack trace: panic at save.rs:10".into()),
            evidence: Some(vec!["\"panic at save.rs:10\"".into()]),
            ..add("Saving still crashes", &["issues:42"])
        }]),
        &shown(&["issues:42"]),
        LedgerLimits::default(),
        3,
    );
    assert_eq!(r.outcomes[0].result, Err(Refusal::Duplicate));
    assert_eq!(l.items.iter().find(|i| i.id == outside), Some(&card));

    // One the developer turned down stays turned down.
    let mut l = Ledger::default();
    l.memory.push(Reported {
        id: "old111".into(),
        title: "Saving crashes".into(),
        category: WATCH_ISSUES.into(),
        sources: vec!["issues:42".into()],
        response: Response::Rejected,
        at_ms: 1,
        outside: Some(true),
    });
    let r = l.apply_outside_ops(
        &ops(vec![add("Saving crashes on Linux", &["issues:42"])]),
        &shown(&["issues:42"]),
        LedgerLimits::default(),
        3,
    );
    assert_eq!(r.outcomes[0].result, Err(Refusal::TurnedDown));
    assert!(l.items.is_empty());
}

#[test]
fn adds_are_marked_outside_and_mode_is_a_recommendation() {
    let mut l = Ledger::default();
    let r = l.apply_outside_ops(
        &ops(vec![
            DoppelOp {
                mode: Some("fix".into()),
                // The model's label is not taken: the source says what
                // this came from.
                watch: Some(WATCH_CI.into()),
                ..add("Saving crashes", &["issues:42"])
            },
            DoppelOp {
                mode: Some("research".into()),
                ..add("A session saw a crash", &["session:raum-codex-7"])
            },
            add("A third card", &["issues:43"]),
        ]),
        &shown(&["issues:42", "issues:43", "session:raum-codex-7"]),
        LedgerLimits::default(),
        1,
    );
    assert_eq!(r.added, 2);
    assert_eq!(r.outcomes[2].result, Err(Refusal::Full));
    assert!(r.escalations.is_empty());
    let first = &l.items[0];
    assert!(first.outside_input);
    assert_eq!(first.watch.as_deref(), Some(WATCH_ISSUES));
    assert_eq!(first.recommended, Some(EscalationMode::Fix));
    assert_eq!(first.status, ItemStatus::Open);
    let second = &l.items[1];
    assert!(second.outside_input);
    assert_eq!(second.watch.as_deref(), Some(WATCH_SESSIONS));
    assert_eq!(second.recommended, Some(EscalationMode::Research));

    // A category the developer switched off takes nothing, whatever the
    // model calls it.
    let mut muted = Ledger::default();
    muted.add_rule("no issues", Some(WATCH_ISSUES), 1).unwrap();
    let r = muted.apply_outside_ops(
        &ops(vec![add("Saving crashes", &["issues:42"])]),
        &shown(&["issues:42"]),
        LedgerLimits::default(),
        2,
    );
    assert_eq!(r.outcomes[0].result, Err(Refusal::SwitchedOff));
}

#[test]
fn no_look_op_touches_an_outside_card() {
    let (mut l, outside, clean) = ledger();
    l.item_mut(&outside).unwrap().status = ItemStatus::Landed;
    let before = l.items.iter().find(|i| i.id == outside).cloned();
    let live = ["raum-claude-1".to_string()];
    let limits = LedgerLimits {
        live_sessions: &live,
        ..LedgerLimits::default()
    };
    for kind in ["resolve", "retire", "reopen", "claim", "escalate", "snooze"] {
        let r = l.apply_ops(&ops(vec![op(kind, &outside)]), limits, 10);
        assert_eq!(r.outcomes[0].result, Err(Refusal::OutsideText), "{kind}");
        assert!(r.escalations.is_empty(), "{kind}");
    }
    assert_eq!(l.items.iter().find(|i| i.id == outside).cloned(), before);

    // A card that is not from outside text is the look's as before.
    let r = l.apply_ops(&ops(vec![op("escalate", &clean)]), limits, 11);
    assert_eq!(r.outcomes[0].result, Ok(clean.clone()));
    let r = l.apply_ops(&ops(vec![op("retire", &clean)]), limits, 12);
    assert_eq!(r.outcomes[0].result, Ok(clean));
}

#[test]
fn an_outside_card_closes_when_its_source_clears() {
    let mut l = Ledger::default();
    l.apply_outside_ops(
        &ops(vec![
            add("Saving crashes", &["issues:42"]),
            add("Two reports of a slow start", &["issues:43", "issues:44"]),
        ]),
        &shown(&["issues:42", "issues:43", "issues:44"]),
        LedgerLimits::default(),
        1,
    );
    let (one, two) = (l.items[0].id.clone(), l.items[1].id.clone());
    // A clean card with the same source is not code's to close here.
    l.items.push(DoppelItem {
        id: "c1c1c1".into(),
        sources: vec!["issues:42".into()],
        status: ItemStatus::Open,
        ..DoppelItem::default()
    });

    // Only one of two sources ended: the second card stays.
    let closed = l.close_outside_cleared(&["issues:42".into(), "issues:43".into()], 5);
    assert_eq!(closed, std::slice::from_ref(&one));
    let first = l.items.iter().find(|i| i.id == one).unwrap();
    assert_eq!(first.status, ItemStatus::Retired);
    assert_eq!(first.note.as_deref(), Some(SOURCE_CLOSED));
    assert_eq!(first.updated_at_ms, 5);
    assert_eq!(
        l.items.iter().find(|i| i.id == two).unwrap().status,
        ItemStatus::Open
    );
    assert_eq!(l.items[2].status, ItemStatus::Open);

    // A card a session is working on stays with it.
    l.item_mut(&two).unwrap().status = ItemStatus::Claimed;
    assert!(
        l.close_outside_cleared(&["issues:43".into(), "issues:44".into()], 6)
            .is_empty()
    );
    l.item_mut(&two).unwrap().status = ItemStatus::Landed;
    assert_eq!(
        l.close_outside_cleared(&["issues:43".into(), "issues:44".into()], 7),
        [two]
    );
}
