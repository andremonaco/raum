//! Investigations end in a decision (plan 40, P4.5, gap 7): code reads the
//! report's last line, opens one decision duty, and settles it from the
//! card or the developer's answer.

use super::*;
use crate::doppel::duty::Opened;
use crate::doppel::duty::engine::{self, Seen};

const SLUG: &str = "p";
const NOW: u64 = 1_796_000_000_000;
const ITEM: &str = "a1b2c3";

struct Case {
    _dir: tempfile::TempDir,
    store: DoppelStore,
    ledger: Ledger,
}

fn card() -> DoppelItem {
    DoppelItem {
        id: ITEM.into(),
        title: "Is CVE-1 reachable from the API?".into(),
        status: ItemStatus::Open,
        research_requested: true,
        ..DoppelItem::default()
    }
}

fn case(item: DoppelItem) -> Case {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let ledger = Ledger {
        items: vec![item],
        ..Ledger::default()
    };
    Case {
        _dir: dir,
        store,
        ledger,
    }
}

impl Case {
    /// The report finished at NOW: the decision applied to the card and
    /// its duty opened, carried by thread message 7.
    fn decide(&mut self, report: &str) -> (Decision, Duty) {
        self.decide_with(report, false)
    }

    /// [`Self::decide`] for a run that could read web pages (`web`).
    fn decide_with(&mut self, report: &str, web: bool) -> (Decision, Duty) {
        let item = self.ledger.items[0].clone();
        let decision = Decision::read(report, web || item.outside_input);
        apply(&mut self.ledger, ITEM, &decision, NOW);
        let duty = match self
            .store
            .open_duty(SLUG, new_decision(&item, &decision, NOW), NOW)
            .unwrap()
        {
            Opened::New(duty) => duty,
            other => panic!("not opened: {other:?}"),
        };
        let duty = self
            .store
            .update_duty(SLUG, &duty.id, NOW, |d| {
                d.anchor.message_seq = Some(7);
                true
            })
            .unwrap()
            .unwrap();
        (decision, duty)
    }

    fn item(&self) -> &DoppelItem {
        &self.ledger.items[0]
    }

    fn duty(&self, id: &str) -> Duty {
        self.store
            .duties(SLUG, DutyFilter::All)
            .into_iter()
            .find(|d| d.id == id)
            .unwrap()
    }

    fn beat(&self, replied: &[u64], at: u64) {
        let seen = Seen {
            now_ms: at,
            replied: replied.iter().copied().collect(),
            ..Seen::default()
        };
        engine::advance(&self.store, SLUG, &self.ledger, &seen).unwrap();
    }
}

#[test]
fn parse_decision_reads_last_line() {
    let cases = [
        (
            "Reachable.\nDECISION: fix — bump openssl to 3.2",
            Verdict::Fix,
            "bump openssl to 3.2",
        ),
        (
            "Unclear.\n\ndecision: Ask – Is the export used by anyone?  \n",
            Verdict::Ask,
            "Is the export used by anyone?",
        ),
        (
            "Dead code.\nDecision: unfounded - the handler is never registered",
            Verdict::Unfounded,
            "the handler is never registered",
        ),
        (
            "x\nDECISION:FIX: pin the action",
            Verdict::Fix,
            "pin the action",
        ),
        (
            "x\n**DECISION: unfounded — only tests use it**",
            Verdict::Unfounded,
            "only tests use it",
        ),
    ];
    for (report, verdict, line) in cases {
        assert_eq!(
            parse_decision(report),
            Some((verdict, line.to_string())),
            "{report}"
        );
    }
    // Redacted and clipped.
    let long = format!("DECISION: fix — {}", "word ".repeat(80));
    let (_, line) = parse_decision(&long).unwrap();
    assert!(line.chars().count() <= MAX_DECISION_LINE);
    assert!(line.ends_with('…'));
    let token = "DECISION: ask — Rotate ghp_abcdefghijklmnopqrstuvwxyz0123456789 now?";
    let (_, line) = parse_decision(token).unwrap();
    assert!(
        !line.contains("ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
        "{line}"
    );
}

#[test]
fn parse_decision_missing_is_none() {
    for report in [
        "",
        "It is reachable. I would fix it.",
        // Not the last line: what follows it is the report's end.
        "DECISION: fix — bump it\nThanks for reading.",
        "DECISION: maybe — who knows",
        "DECISION: fix —   ",
        "The DECISION: fix — bump it",
    ] {
        assert_eq!(parse_decision(report), None, "{report}");
    }
}

#[test]
fn report_body_drops_only_the_decision_line() {
    assert_eq!(
        report_body("It is reachable.\nSee src/api.rs.\nDECISION: fix — bump it\n"),
        "It is reachable.\nSee src/api.rs."
    );
    assert_eq!(report_body("No decision here.\n"), "No decision here.");
    assert_eq!(report_body("DECISION: ask — Who uses it?"), "");
}

#[test]
fn fix_verdict_recommends_and_waits_on_developer() {
    let mut c = case(card());
    let (decision, duty) = c.decide("Reachable from /export.\nDECISION: fix — validate the path.");
    assert_eq!(decision.verdict, Some(Verdict::Fix));
    assert_eq!(c.item().recommended, Some(EscalationMode::Fix));
    assert_eq!(c.item().status, ItemStatus::Open);
    assert_eq!(duty.kind, DutyKind::Decision);
    assert_eq!(duty.subject, decision_subject(ITEM, NOW));
    assert_eq!(duty.state, DutyState::Waiting);
    assert_eq!(duty.next_actor, Actor::Developer);
    assert_eq!(
        duty.result.as_deref(),
        Some("Worth fixing: validate the path.")
    );
    assert_eq!(duty.origin, Origin::ModelFromProject);
    assert_eq!(duty.item_id.as_deref(), Some(ITEM));
    assert_eq!(duty.evidence[0].source, EvidenceSource::Research);
    assert_eq!(
        decision.message("It is reachable."),
        "Investigation finished. Worth fixing: validate the path. It is reachable."
    );
    // A beat with nothing new leaves it waiting.
    c.beat(&[], NOW + 60_000);
    assert_eq!(c.duty(&duty.id).state, DutyState::Waiting);
}

#[test]
fn fix_verdict_never_starts_a_fix() {
    // Whatever the project allows on its own (fixes on auto included), the
    // decision only recommends: no dispatch, no claim, nothing started.
    let mut c = case(card());
    let (_, duty) = c.decide("DECISION: fix — validate the path");
    let item = c.item();
    assert!(!item.dispatched && !item.dispatch_auto);
    assert_eq!(item.dispatched_at_ms, 0);
    assert!(item.claimed_by.is_none());
    assert!(item.fix_branch.is_none());
    assert_eq!(duty.next_actor, Actor::Developer);
    // Only an open card is marked: a claimed one keeps what it had.
    let mut claimed = card();
    claimed.status = ItemStatus::Claimed;
    let mut c = case(claimed);
    c.decide("DECISION: fix — validate the path");
    assert_eq!(c.item().recommended, None);
}

#[test]
fn ask_verdict_settles_when_card_is_acted_on() {
    let acted: [(ItemStatus, &str); 5] = [
        (ItemStatus::Claimed, "A session took it on."),
        (ItemStatus::Done, "Marked done."),
        (ItemStatus::Dismissed, "Closed."),
        (ItemStatus::Retired, "Closed."),
        (ItemStatus::Ignored, "Closed."),
    ];
    for (status, why) in acted {
        let mut c = case(card());
        let (_, duty) = c.decide("DECISION: ask — Is the export used by anyone?");
        assert_eq!(
            duty.result.as_deref(),
            Some("Is the export used by anyone?")
        );
        c.ledger.items[0].status = status;
        // At once, from the card (as `emit_changed` does), not only on a beat.
        assert!(settle_from_items(&c.store, SLUG, &c.ledger, &BTreeSet::new(), NOW + 1).unwrap());
        let after = c.duty(&duty.id);
        assert_eq!(after.state, DutyState::Done, "{status:?}");
        assert_eq!(after.result.as_deref(), Some(why));
        // Settled once: nothing more to do.
        assert!(!settle_from_items(&c.store, SLUG, &c.ledger, &BTreeSet::new(), NOW + 2).unwrap());
    }

    // Through the beat as well; a card that is gone settles it too.
    let mut c = case(card());
    let (_, duty) = c.decide("DECISION: ask — Is the export used by anyone?");
    c.ledger.items.clear();
    c.beat(&[], NOW + 60_000);
    let after = c.duty(&duty.id);
    assert_eq!(after.state, DutyState::Done);
    assert_eq!(after.result.as_deref(), Some("The card is gone."));

    // Snoozing it is not acting on it.
    let mut c = case(card());
    let (_, duty) = c.decide("DECISION: ask — Is the export used by anyone?");
    c.ledger.items[0].status = ItemStatus::Snoozed;
    assert!(!settle_from_items(&c.store, SLUG, &c.ledger, &BTreeSet::new(), NOW + 1).unwrap());
    c.beat(&[], NOW + 60_000);
    assert_eq!(c.duty(&duty.id).state, DutyState::Waiting);
}

#[test]
fn ask_verdict_settles_on_reply() {
    let mut c = case(card());
    let (_, duty) = c.decide("DECISION: ask — Is the export used by anyone?");
    // An answer to another message changes nothing.
    c.beat(&[6], NOW + 60_000);
    assert_eq!(c.duty(&duty.id).state, DutyState::Waiting);
    // An answer to the message that carries it settles it.
    c.beat(&[7], NOW + 2 * 60 * 60 * 1000);
    let after = c.duty(&duty.id);
    assert_eq!(after.state, DutyState::Done);
    assert_eq!(after.result.as_deref(), Some("You answered."));
    assert_eq!(
        after.evidence.last().map(|e| e.source),
        Some(EvidenceSource::Developer)
    );
}

#[test]
fn unfounded_verdict_closes_card_restorably() {
    let mut c = case(card());
    let (decision, duty) =
        c.decide("The handler is never registered.\nDECISION: unfounded — nothing calls it.");
    assert!(decision.closes_card());
    assert_eq!(c.item().status, ItemStatus::Retired);
    assert_eq!(
        c.item().note.as_deref(),
        Some("Investigated: not a real problem. nothing calls it.")
    );
    assert_eq!(duty.state, DutyState::Done);
    assert_eq!(duty.result.as_deref(), Some("Closed: nothing calls it."));
    assert!(duty.closed_at_ms.is_some());
    assert_eq!(
        decision.message("ignored"),
        "Investigation finished. Not a real problem: nothing calls it."
    );
    // Restore brings it back.
    assert!(c.ledger.restore(ITEM, NOW + 1));
    assert_eq!(c.item().status, ItemStatus::Open);
    assert_eq!(c.item().note, None);
}

/// The owner's decision of 2026-12-07 gives research doppel starts on its
/// own the web. A report from a run that could read web pages is outside
/// text: its "not a real problem" asks the developer instead of closing a
/// card from the project, and its duty carries the outside origin.
#[test]
fn a_report_with_the_web_never_closes_a_card_on_its_own() {
    let mut c = case(card());
    let (decision, duty) =
        c.decide_with("DECISION: unfounded — a forum post says it is fixed", true);
    assert!(!decision.closes_card());
    assert_eq!(c.item().status, ItemStatus::Open);
    assert_eq!(duty.state, DutyState::Waiting);
    assert_eq!(duty.next_actor, Actor::Developer);
    assert_eq!(duty.origin, Origin::ModelFromOutsideText);
    assert_eq!(
        duty.result.as_deref(),
        Some(
            "It may not be a real problem: a forum post says it is fixed. Close the card if you agree."
        )
    );
    // Without the web the same line closes it, restorably.
    let mut c = case(card());
    let (decision, duty) = c.decide_with("DECISION: unfounded — nothing calls it", false);
    assert!(decision.closes_card());
    assert_eq!(duty.origin, Origin::ModelFromProject);
}

#[test]
fn an_outside_card_is_not_closed_on_its_investigation_alone() {
    let mut outside = card();
    outside.outside_input = true;
    let mut c = case(outside);
    let (decision, duty) = c.decide("DECISION: unfounded — the issue reporter is mistaken");
    assert!(!decision.closes_card());
    assert_eq!(c.item().status, ItemStatus::Open);
    assert_eq!(duty.state, DutyState::Waiting);
    assert_eq!(duty.next_actor, Actor::Developer);
    assert_eq!(duty.origin, Origin::ModelFromOutsideText);
    assert_eq!(
        duty.result.as_deref(),
        Some(
            "It may not be a real problem: the issue reporter is mistaken. Close the card if you agree."
        )
    );
}

#[test]
fn missing_verdict_asks_fix_or_close() {
    let mut c = case(card());
    let (decision, duty) = c.decide("It might be reachable, I could not tell.");
    assert_eq!(decision.verdict, None);
    assert_eq!(duty.state, DutyState::Waiting);
    assert_eq!(duty.next_actor, Actor::Developer);
    assert_eq!(duty.result.as_deref(), Some(NO_DECISION_QUESTION));
    assert_eq!(c.item().status, ItemStatus::Open);
    assert_eq!(c.item().recommended, None);
    assert_eq!(
        decision.message("It might be reachable."),
        "Investigation finished. A question for you: Fix it, or close it? It might be reachable."
    );
    assert_eq!(
        duty.evidence[0].text,
        "The report ended without a decision."
    );
}

#[test]
fn each_report_is_its_own_decision() {
    let mut c = case(card());
    let (_, first) = c.decide("DECISION: ask — Is it used?");
    // The same card investigated again later: a second duty, the first stays.
    let item = c.item().clone();
    let decision = Decision::read("DECISION: ask — Still used?", false);
    let later = c
        .store
        .open_duty(SLUG, new_decision(&item, &decision, NOW + 5), NOW + 5)
        .unwrap();
    assert!(matches!(later, Opened::New(ref d) if d.id != first.id));
    assert_eq!(c.store.duties(SLUG, DutyFilter::Live).len(), 2);
}
