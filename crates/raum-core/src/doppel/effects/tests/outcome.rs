//! A result the owner handed doppel in the chat (enable-proactive-doppel,
//! task 5.1), as an effect: stored as it was decided, never applied to the
//! ledger or undone, and worded from its terms and the receipt code made.

use crate::doppel::effects::*;
use crate::doppel::model::{Ledger, ThreadMessage, ThreadRole};
use crate::doppel::outcome::{Deadline, DelegationTerms, deadline_label};
use crate::usage::time::parse_rfc3339_ms;

fn ms(at: &str) -> u64 {
    u64::try_from(parse_rfc3339_ms(at).unwrap()).unwrap()
}

fn friday() -> Deadline {
    Deadline {
        date: "2026-12-18".into(),
        said: "friday".into(),
        due_ms: ms("2026-12-18T23:59:59Z"),
        utc_offset_minutes: 0,
    }
}

fn delegated(state: EffectState, outcome_id: Option<&str>) -> MessageEffect {
    MessageEffect::new(
        4,
        Effect::Outcome {
            terms: DelegationTerms {
                project_slug: "shop".into(),
                project_name: "Shop".into(),
                version: "0.3.0".into(),
                due: Some(friday()),
                said: "Get Shop 0.3.0 ready for release by Friday".into(),
            },
            outcome_id: outcome_id.map(str::to_string),
        },
        state,
        1,
    )
}

#[test]
fn an_outcome_effect_round_trips_and_only_one_it_opened_is_read_after_the_commit() {
    let e = delegated(EffectState::Applied, Some("o1"));
    let json = serde_json::to_value(&e).unwrap();
    assert_eq!(json["kind"], "outcome");
    assert_eq!(json["terms"]["version"], "0.3.0");
    assert_eq!(json["terms"]["due"]["said"], "friday");
    assert_eq!(json["outcome_id"], "o1");
    assert_eq!(serde_json::from_value::<MessageEffect>(json).unwrap(), e);
    assert_eq!(e.kind(), "outcome");
    assert_eq!(e.effect.item_id(), None);
    assert!(e.effect.after_commit());
    assert!(!delegated(EffectState::Applied, None).effect.after_commit());
}

#[test]
fn an_outcome_never_touches_the_ledger_and_has_no_undo() {
    let mut ledger = Ledger::default();
    let before = ledger.clone();
    let message = ThreadMessage {
        seq: 4,
        role: ThreadRole::User,
        text: "Get Shop 0.3.0 ready for release by Friday".into(),
        ..ThreadMessage::default()
    };
    let ctx = ApplyCtx {
        message: &message,
        clicked: true,
        offset_min: 0,
    };
    let mut waiting = delegated(EffectState::Awaiting, None);
    apply(&mut waiting, &mut ledger, &ctx, 2);
    // Only the service decides it (`outcome::accept_in`).
    assert_eq!(waiting.state, EffectState::Awaiting);
    assert_eq!(ledger, before);
    let mut taken = delegated(EffectState::Applied, Some("o1"));
    assert_eq!(
        undo(&mut taken, &mut ledger, 3),
        Err(NOTHING_TO_UNDO.to_string())
    );
}

#[test]
fn an_outcome_is_worded_from_its_terms_and_its_receipt() {
    let by = deadline_label(&friday(), friday().due_ms);
    let mut e = delegated(EffectState::Awaiting, None);
    e.asked = true;
    let shown = view(&e, "Shop", |_| None, 0);
    assert_eq!(shown.kind, "outcome");
    assert_eq!(
        shown.line,
        format!(
            "Should I get Shop 0.3.0 ready for release by {by} (end of day)? I stop at ready: \
             merging it, tagging and publishing stay with you."
        )
    );
    assert_eq!(question_text(&e, "Shop", |_| None, 0), shown.line);
    let labels: Vec<String> = shown.choices.into_iter().map(|c| c.label).collect();
    assert_eq!(labels, ["Take it on", "Don't"]);
    assert_eq!(shown.outcome, None);

    // Answered: the receipt it took on with, or that it did not.
    let receipt = "I'll get Shop 0.3.0 ready for release.";
    e.state = EffectState::Applied;
    e.note = Some(receipt.into());
    let shown = view(&e, "Shop", |_| None, 0);
    assert_eq!(shown.outcome.as_deref(), Some(receipt));
    assert!(shown.choices.is_empty());
    assert_eq!(shown.undo_label, None);
    e.state = EffectState::Declined;
    e.note = None;
    assert_eq!(
        view(&e, "Shop", |_| None, 0).outcome.as_deref(),
        Some("Not taken on.")
    );

    // Typed and taken on, or refused: its note is its receipt line.
    let mut typed = delegated(EffectState::Applied, Some("o1"));
    typed.note = Some(receipt.into());
    let mut asked_again = delegated(EffectState::Refused, None);
    asked_again.note = Some("Which version should the release be?".into());
    assert_eq!(
        receipt_lines(&[typed, asked_again], "Shop", |_| None, 0),
        vec![
            receipt.to_string(),
            "Which version should the release be?".to_string()
        ]
    );
}
