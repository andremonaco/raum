use super::*;

mod chat;
mod evolve;
mod model;
mod outcome;
mod stage;
mod web;
use crate::doppel::model::{Ledger, ThreadRole};

fn instruction(text: &str) -> MessageEffect {
    MessageEffect::new(
        7,
        Effect::Instruction {
            text: text.into(),
            watch: None,
            lean: Lean::More,
            scope: MessageScope::Project,
            global_hint: false,
            rule_id: None,
        },
        EffectState::Applied,
        10,
    )
}

fn unrule(rule_id: &str, text: &str) -> MessageEffect {
    MessageEffect::new(
        7,
        Effect::Unrule {
            rule_id: rule_id.into(),
            text: text.into(),
            watch: None,
            scope: MessageScope::Project,
        },
        EffectState::Applied,
        10,
    )
}

fn task(title: &str) -> MessageEffect {
    MessageEffect::new(
        7,
        Effect::Task {
            title: title.into(),
            why: ASKED_IN_THE_CHAT.into(),
            prompt: title.into(),
            item_id: None,
        },
        EffectState::Applied,
        10,
    )
}

/// Apply `effects` as a chat turn does, numbered in turn order.
fn turn(ledger: &mut Ledger, mut effects: Vec<MessageEffect>) -> Vec<MessageEffect> {
    for (ord, e) in effects.iter_mut().enumerate() {
        e.ord = u32::try_from(ord).unwrap();
    }
    let message = ThreadMessage {
        seq: 7,
        role: ThreadRole::User,
        text: "hm".into(),
        ..ThreadMessage::default()
    };
    let ctx = ApplyCtx {
        message: &message,
        clicked: false,
        offset_min: 0,
    };
    apply_all(&mut effects, ledger, &ctx, 10);
    effects
}

#[test]
fn applying_records_what_was_stored() {
    let mut ledger = Ledger::default();
    let old = ledger.add_rule("Be brief", None, 1).unwrap();
    let effects = turn(
        &mut ledger,
        vec![
            instruction("Leave the docs alone"),
            unrule(&old, "Be brief"),
            task("Cover the retry path"),
        ],
    );
    let kinds: Vec<(String, u32, EffectState)> =
        effects.iter().map(|e| (e.kind(), e.ord, e.state)).collect();
    assert_eq!(
        kinds,
        vec![
            ("instruction".into(), 0, EffectState::Applied),
            ("unrule".into(), 1, EffectState::Applied),
            ("task".into(), 2, EffectState::Applied),
        ]
    );
    assert!(
        effects
            .iter()
            .all(|e| e.message_seq == 7 && !e.pending_write)
    );
    // What was stored; a dropped rule as it was.
    let Effect::Instruction { rule_id, .. } = &effects[0].effect else {
        panic!("not an instruction");
    };
    assert!(ledger.rules.iter().any(|r| Some(&r.id) == rule_id.as_ref()));
    assert!(effects[0].after.is_some() && effects[0].before.is_none());
    let Effect::Unrule { text, rule_id, .. } = &effects[1].effect else {
        panic!("not an unrule");
    };
    assert_eq!((text.as_str(), rule_id), ("Be brief", &old));
    assert!(effects[1].before.is_some() && effects[1].after.is_none());
    assert!(!ledger.rules.iter().any(|r| r.id == old));
    let Effect::Task { title, item_id, .. } = &effects[2].effect else {
        panic!("not a task");
    };
    assert_eq!(title, "Cover the retry path");
    assert_eq!(effects[2].after, item_id.clone().map(Value::String));
}

#[test]
fn receipt_lines_never_claim_what_was_refused() {
    let mut ledger = Ledger::default();
    ledger.add_rule("Be brief", None, 1).unwrap();
    let effects = turn(
        &mut ledger,
        vec![
            instruction("be BRIEF"),
            unrule("nope00", ""),
            task("Write docs"),
            task("Write docs"),
        ],
    );
    let states: Vec<EffectState> = effects.iter().map(|e| e.state).collect();
    assert_eq!(
        states,
        [
            EffectState::Refused,
            EffectState::Refused,
            EffectState::Applied,
            EffectState::Refused
        ]
    );
    let lines = receipt_lines(&effects, "shop", |_| None, 0);
    assert_eq!(
        lines,
        vec![
            "Already noted: \"be BRIEF\"".to_string(),
            "No such instruction to remove.".to_string(),
            "Added a card: Write docs".to_string(),
            "Not added: Write docs (it is already on the list).".to_string(),
        ]
    );
    // Nothing refused reads as done.
    for line in [&lines[0], &lines[1], &lines[3]] {
        assert!(
            !line.starts_with("Noted")
                && !line.starts_with("Added")
                && !line.starts_with("Dropped")
        );
    }
    // The wording of every refusal a chat turn shows, and no em dash.
    let all = [
        rule_refused(Refusal::OutsideText, "x"),
        rule_refused(Refusal::Duplicate, "x"),
        rule_refused(Refusal::Full, "x"),
        unrule_refused(Refusal::OutsideText, ""),
        unrule_refused(Refusal::OutsideText, "x"),
        unrule_refused(Refusal::NotFound, ""),
        add_refused(Refusal::NoEvidence, "x"),
        add_refused(Refusal::Duplicate, "x"),
        add_refused(Refusal::TurnedDown, "x"),
        add_refused(Refusal::SwitchedOff, "x"),
        add_refused(Refusal::Full, "x"),
        Some(already_off(Capability::Fix, "shop")),
    ];
    assert!(
        all.iter()
            .all(|l| l.as_deref().is_some_and(|l| !l.contains('\u{2014}')))
    );
    assert_eq!(
        all[0].as_deref(),
        Some(
            "Not saved: \"x\". This turn read text from outside your team. \
             Say it again in a message of its own."
        )
    );
    assert_eq!(
        all[11].as_deref(),
        Some("Starting fixes is already off in shop.")
    );
    assert_eq!(add_refused(Refusal::Invalid, "x"), None);
    assert_eq!(rule_refused(Refusal::NotHere, "x"), None);
}

#[test]
fn applied_effects_say_what_was_stored() {
    let ask = |before: bool| MessageEffect {
        before: before.then(|| location("p", "auto")),
        after: before.then(|| location("p", "ask")),
        ..MessageEffect::new(
            1,
            Effect::Ask {
                capability: Capability::Research,
                scope: MessageScope::Project,
            },
            EffectState::Applied,
            1,
        )
    };
    let global = MessageEffect::new(
        1,
        Effect::Instruction {
            text: "no ideas".into(),
            watch: None,
            lean: Lean::Less,
            scope: MessageScope::All,
            global_hint: false,
            rule_id: None,
        },
        EffectState::Applied,
        1,
    );
    let changed = MessageEffect {
        state: EffectState::Failed,
        note: Some(CHANGED_SINCE.into()),
        ..global.clone()
    };
    let lines = receipt_lines(
        &[ask(true), ask(false), global, changed],
        "shop",
        |_| None,
        0,
    );
    assert_eq!(
        lines,
        vec![
            "I'll ask before investigating in shop again.".to_string(),
            "I already ask before investigating in shop.".to_string(),
            "Noted for all projects: \"no ideas\"".to_string(),
            CHANGED_SINCE.to_string(),
        ]
    );
}

#[test]
fn a_failed_save_turns_every_effect_into_failed() {
    let mut ledger = Ledger::default();
    let mut effects = turn(
        &mut ledger,
        vec![
            instruction("Be brief"),
            instruction("be brief"),
            task("Write docs"),
        ],
    );
    effects[0].pending_write = true;
    assert_eq!(
        effects.iter().map(|e| e.state).collect::<Vec<_>>(),
        vec![
            EffectState::Applied,
            EffectState::Refused,
            EffectState::Applied
        ]
    );
    mark_failed(&mut effects, "database is locked", 20);
    assert!(effects.iter().all(|e| e.state == EffectState::Failed
        && e.note.as_deref() == Some("database is locked")
        && !e.pending_write
        && e.updated_at_ms == 20));
    // One line, said once.
    assert_eq!(
        receipt_lines(&effects, "shop", |_| None, 0),
        vec!["I could not save that (database is locked).".to_string()]
    );
}

#[test]
fn an_effect_round_trips_as_stored() {
    let mut e = MessageEffect {
        ord: 2,
        receipt_seq: Some(5),
        before: Some(location("p", "auto")),
        after: Some(location("p", "ask")),
        pending_write: true,
        ..MessageEffect::new(
            3,
            Effect::Ask {
                capability: Capability::Fix,
                scope: MessageScope::Project,
            },
            EffectState::Applied,
            1,
        )
    };
    let json = serde_json::to_value(&e).unwrap();
    assert_eq!(json["kind"], "ask");
    assert_eq!(json["capability"], "fix");
    assert_eq!(json["pending_write"], true);
    assert_eq!(serde_json::from_value::<MessageEffect>(json).unwrap(), e);
    // A settled one leaves the flag out.
    e.pending_write = false;
    let json = serde_json::to_value(&e).unwrap();
    assert!(json.get("pending_write").is_none());
    assert_eq!(serde_json::from_value::<MessageEffect>(json).unwrap(), e);
    assert_eq!(e.kind(), "ask");
}
