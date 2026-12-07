//! A finished investigation's decision in the thread, and how the
//! developer's answer settles it (plan 40, P4.5).

use super::decision::{replied, settle_from_items};
use super::*;
use raum_core::doppel::duty::decision::{NO_DECISION_QUESTION, Verdict};
use raum_core::doppel::effects::{Effect, EffectState, MessageEffect};
use raum_core::doppel::{
    DoppelItem, Duty, DutyKind, DutyState, ItemStatus, ReplyCertainty, TurnWrite,
};

const SLUG: &str = "p";
const ITEM: &str = "a1b2c3";

fn service() -> (tempfile::TempDir, DoppelService) {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    svc.mutate(SLUG, |ledger, now| {
        ledger.items.push(DoppelItem {
            id: ITEM.into(),
            title: "Is CVE-1 reachable from the API?".into(),
            status: ItemStatus::Open,
            created_at_ms: now,
            updated_at_ms: now,
            ..DoppelItem::default()
        });
        true
    });
    (dir, svc)
}

fn decisions(svc: &DoppelService) -> Vec<Duty> {
    svc.store()
        .duties(SLUG, DutyFilter::All)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Decision)
        .collect()
}

/// The developer writes `text` under the decision's message.
fn answer(svc: &DoppelService, to: u64, certainty: ReplyCertainty, text: &str) -> ThreadMessage {
    svc.append(
        SLUG,
        ThreadMessage {
            at_ms: now_ms(),
            role: ThreadRole::User,
            text: text.into(),
            reply_to: Some(to),
            reply_certainty: Some(certainty),
            ..ThreadMessage::default()
        },
    )
    .unwrap()
}

#[test]
fn every_report_on_a_card_posts_one_message_with_its_decision() {
    let (_dir, svc) = service();
    let report = "Reachable from /export when the flag is on.\nDECISION: fix — validate the path";
    let decision = svc.record_decision(SLUG, ITEM, report, false, now_ms());
    assert_eq!(decision.verdict, Some(Verdict::Fix));

    let duties = decisions(&svc);
    assert_eq!(duties.len(), 1);
    let duty = &duties[0];
    assert_eq!(duty.state, DutyState::Waiting);
    assert_eq!(duty.item_id.as_deref(), Some(ITEM));

    let thread = svc.thread(SLUG, 10);
    assert_eq!(thread.len(), 1, "{thread:?}");
    let message = &thread[0];
    assert_eq!(message.role, ThreadRole::Doppel);
    assert_eq!(message.item_id.as_deref(), Some(ITEM));
    assert_eq!(message.duty_id.as_deref(), Some(duty.id.as_str()));
    assert_eq!(duty.anchor.message_seq, Some(message.seq));
    assert_eq!(
        message.text,
        "Investigation finished. Worth fixing: validate the path. Reachable from /export when \
         the flag is on."
    );
    // The card itself is changed by the caller, in the report's own write.
    assert_eq!(svc.ledger(SLUG).items[0].recommended, None);
}

#[test]
fn a_long_report_shows_its_start_and_points_at_the_card() {
    let (_dir, svc) = service();
    let report = format!(
        "{}\nDECISION: ask — Is the export used?",
        "word ".repeat(100)
    );
    svc.record_decision(SLUG, ITEM, &report, false, now_ms());
    let text = &svc.thread(SLUG, 1)[0].text;
    assert!(
        text.starts_with("Investigation finished. A question for you: Is the export used? word")
    );
    assert!(text.ends_with("… (full report on the card)"), "{text}");
    assert!(!text.contains("DECISION"), "{text}");
}

#[test]
fn a_report_without_a_decision_asks_fix_or_close() {
    let (_dir, svc) = service();
    svc.record_decision(SLUG, ITEM, "I could not tell.", false, now_ms());
    let duty = &decisions(&svc)[0];
    assert_eq!(duty.result.as_deref(), Some(NO_DECISION_QUESTION));
    assert_eq!(
        svc.thread(SLUG, 1)[0].text,
        "Investigation finished. A question for you: Fix it, or close it? I could not tell."
    );
}

#[test]
fn probable_thanks_does_not_settle() {
    let (_dir, svc) = service();
    svc.record_decision(
        SLUG,
        ITEM,
        "DECISION: ask — Is the export used?",
        false,
        now_ms(),
    );
    let seq = decisions(&svc)[0].anchor.message_seq.unwrap();
    let store = svc.store();
    let ledger = svc.ledger(SLUG);

    // A "thanks" that only followed the message, and changed nothing.
    answer(&svc, seq, ReplyCertainty::Probable, "thanks!");
    assert!(replied(store, SLUG).is_empty());
    assert!(!settle_from_items(store, SLUG, &ledger));
    assert_eq!(decisions(&svc)[0].state, DutyState::Waiting);

    // doppel's own rows answering it never count.
    svc.append(
        SLUG,
        ThreadMessage {
            role: ThreadRole::Doppel,
            text: "Noted.".into(),
            reply_to: Some(seq),
            reply_certainty: Some(ReplyCertainty::Explicit),
            ..ThreadMessage::default()
        },
    )
    .unwrap();
    assert!(replied(store, SLUG).is_empty());

    // A probable answer that changed something counts.
    let said = answer(&svc, seq, ReplyCertainty::Probable, "yes, look into it");
    store
        .commit_turn(
            SLUG,
            TurnWrite {
                message_seq: said.seq,
                ledger: None,
                effects: vec![MessageEffect::new(
                    said.seq,
                    Effect::Task {
                        title: "Check who calls /export".into(),
                        why: "You asked for this in the chat.".into(),
                        prompt: "Check who calls /export".into(),
                        item_id: None,
                    },
                    EffectState::Applied,
                    now_ms(),
                )],
                receipts: Vec::new(),
                ingest: None,
            },
        )
        .unwrap();
    assert_eq!(replied(store, SLUG), [seq].into_iter().collect());
    assert!(settle_from_items(store, SLUG, &ledger));
    let duty = &decisions(&svc)[0];
    assert_eq!(duty.state, DutyState::Done);
    assert_eq!(duty.result.as_deref(), Some("You answered."));
}

#[test]
fn an_explicit_reply_settles_its_decision() {
    let (_dir, svc) = service();
    svc.record_decision(
        SLUG,
        ITEM,
        "DECISION: ask — Is the export used?",
        false,
        now_ms(),
    );
    let seq = decisions(&svc)[0].anchor.message_seq.unwrap();
    answer(&svc, seq, ReplyCertainty::Explicit, "no, nobody uses it");
    assert!(settle_from_items(svc.store(), SLUG, &svc.ledger(SLUG)));
    assert_eq!(decisions(&svc)[0].state, DutyState::Done);
}

#[test]
fn acting_on_the_card_settles_its_decision() {
    let (_dir, svc) = service();
    svc.record_decision(
        SLUG,
        ITEM,
        "DECISION: fix — validate the path",
        false,
        now_ms(),
    );
    svc.mutate(SLUG, |ledger, now| {
        ledger.dismiss(ITEM, raum_core::doppel::DismissReason::NotWanted, now)
    });
    assert!(settle_from_items(svc.store(), SLUG, &svc.ledger(SLUG)));
    let duty = &decisions(&svc)[0];
    assert_eq!(duty.state, DutyState::Done);
    assert_eq!(duty.result.as_deref(), Some("Closed."));
}
