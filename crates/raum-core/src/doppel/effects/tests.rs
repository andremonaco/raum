use super::*;

mod chat;
use crate::doppel::ledger::LedgerLimits;
use crate::doppel::model::{DismissReason, DoppelOp};

const KEY: &str = "sk-ant-api03-abcdefghijklmnop1234";

fn op(kind: &str) -> DoppelOp {
    DoppelOp {
        op: kind.into(),
        ..DoppelOp::default()
    }
}

fn add(title: &str) -> DoppelOp {
    DoppelOp {
        title: Some(title.into()),
        why: Some("because".into()),
        evidence: Some(vec!["src/a.rs:1".into()]),
        ..op("add")
    }
}

fn rule(text: &str) -> DoppelOp {
    DoppelOp {
        note: Some(text.into()),
        ..op("rule")
    }
}

fn chat() -> LedgerLimits<'static> {
    LedgerLimits {
        max_open: 50,
        allow_rules: true,
        ..LedgerLimits::default()
    }
}

/// Apply `ops` as a chat turn would and return its effects.
fn turn(ledger: &mut Ledger, ops: Vec<DoppelOp>) -> Vec<MessageEffect> {
    let ops = DoppelOps { reply: None, ops };
    let rules_before = ledger.rules.clone();
    let report = ledger.apply_ops(&ops, chat(), 10);
    from_turn(&ops, &report.outcomes, &rules_before, ledger, 7, 10)
}

fn message(seq: u64) -> ThreadMessage {
    ThreadMessage {
        seq,
        role: ThreadRole::User,
        text: "hm".into(),
        ..ThreadMessage::default()
    }
}

#[test]
fn a_turn_records_instructions_tasks_and_asks_only() {
    let mut ledger = Ledger::default();
    let old = ledger.add_rule("Be brief", None, 1).unwrap();
    let card = {
        let ops = DoppelOps {
            reply: None,
            ops: vec![add("Fix the parser")],
        };
        ledger.apply_ops(&ops, chat(), 2);
        ledger.items[0].id.clone()
    };
    let upkeep = vec![
        DoppelOp {
            kind: Some("deploy".into()),
            note: Some("Runs on Fly.io".into()),
            ..op("know")
        },
        DoppelOp {
            prompt: Some("fly status -a web".into()),
            note: Some("is it up".into()),
            ..op("probe")
        },
        DoppelOp {
            id: Some(card.clone()),
            mode: Some("research".into()),
            ..op("escalate")
        },
        DoppelOp {
            id: Some(card.clone()),
            note: Some("old".into()),
            ..op("retire")
        },
        op("forget"),
        op("claim"),
        op("resolve"),
        op("reopen"),
    ];
    assert!(turn(&mut ledger.clone(), upkeep).is_empty());

    let effects = turn(
        &mut ledger,
        vec![
            rule(&format!("Leave the docs alone, {KEY}")),
            DoppelOp {
                id: Some(old.clone()),
                ..op("unrule")
            },
            add("Cover the retry path"),
            DoppelOp {
                note: Some("old".into()),
                ..op("know")
            },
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
    // What was stored, redacted; a dropped rule as it was.
    let Effect::Instruction { text, rule_id, .. } = &effects[0].effect else {
        panic!("not an instruction");
    };
    assert!(text.starts_with("Leave the docs alone, ") && !text.contains(KEY));
    assert!(ledger.rules.iter().any(|r| Some(&r.id) == rule_id.as_ref()));
    assert!(effects[0].after.is_some() && effects[0].before.is_none());
    let Effect::Unrule { text, rule_id, .. } = &effects[1].effect else {
        panic!("not an unrule");
    };
    assert_eq!((text.as_str(), rule_id), ("Be brief", &old));
    assert!(effects[1].before.is_some() && effects[1].after.is_none());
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
    let id = {
        let ops = DoppelOps {
            reply: None,
            ops: vec![add("Fix the parser")],
        };
        ledger.apply_ops(&ops, chat(), 2);
        ledger.items[0].id.clone()
    };
    assert!(ledger.dismiss(&id, DismissReason::NotWanted, 3));
    let effects = turn(
        &mut ledger,
        vec![
            rule("be BRIEF"),
            DoppelOp {
                id: Some("nope00".into()),
                ..op("unrule")
            },
            add("Fix the parser"),
            add("Write docs"),
        ],
    );
    assert!(
        effects
            .iter()
            .take(3)
            .all(|e| e.state == EffectState::Refused)
    );
    let lines = receipt_lines(&effects, "shop", |_| None, 0);
    assert_eq!(
        lines,
        vec![
            "Already noted: \"be BRIEF\"".to_string(),
            "No such instruction to remove.".to_string(),
            "Not added: Fix the parser (you turned it down before).".to_string(),
            "Added a card: Write docs".to_string(),
        ]
    );
    // Nothing refused reads as done.
    for line in &lines[..3] {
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
        vec![rule("Be brief"), rule("be brief"), add("Write docs")],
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
fn an_empty_answer_with_nothing_changed_is_not_called_noted() {
    let addressed = message(4);
    let turn = ChatTurn {
        addressed: &addressed,
        run_id: "r1",
        now_ms: 9,
        reply: Some("   "),
        error: None,
    };
    let rows = chat_rows(&turn, &[], Vec::new());
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.message.role, ThreadRole::Event);
    assert_eq!(row.message.text, NO_ANSWER);
    assert_ne!(row.message.text, "Noted.");
    assert_eq!(row.message.reply_to, Some(4));
    assert_eq!(row.message.reply_certainty, Some(ReplyCertainty::Explicit));
    assert_eq!(row.message.run_id.as_deref(), Some("r1"));
    assert!(row.ords.is_empty());

    // A failed run says what went wrong instead.
    let failed = ChatTurn {
        reply: None,
        error: Some("timed out\nstack"),
        ..turn
    };
    let rows = chat_rows(&failed, &[], Vec::new());
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].message.text,
        "I could not answer just now (timed out). Nothing was lost; ask again."
    );
}

#[test]
fn the_receipt_comes_before_the_reply_and_both_answer_the_message() {
    let mut ledger = Ledger::default();
    let effects = turn(
        &mut ledger,
        vec![rule("Be brief"), add("Write docs"), add("Write docs")],
    );
    let addressed = message(4);
    let turn = ChatTurn {
        addressed: &addressed,
        run_id: "r1",
        now_ms: 9,
        reply: Some(" Sure, docs it is. "),
        error: None,
    };
    let receipt = receipt_lines(&effects, "shop", |_| None, 0);
    let rows = chat_rows(&turn, &effects, receipt);
    let shape: Vec<(ThreadRole, &str, Vec<u32>)> = rows
        .iter()
        .map(|r| (r.message.role, r.message.text.as_str(), r.ords.clone()))
        .collect();
    assert_eq!(
        shape,
        vec![
            (
                ThreadRole::Doppel,
                "Noted for shop: \"Be brief\"\nAdded a card: Write docs\nNot added: Write docs (it is already on the list).",
                vec![0, 1, 2]
            ),
            (ThreadRole::Event, "New: Write docs", vec![]),
            (ThreadRole::Doppel, "Sure, docs it is.", vec![]),
        ]
    );
    assert_eq!(
        rows[1].message.item_id,
        ledger.items.first().map(|i| i.id.clone())
    );
    for row in &rows {
        assert_eq!(row.message.reply_to, Some(4));
        assert_eq!(row.message.reply_certainty, Some(ReplyCertainty::Explicit));
        assert_eq!(row.message.run_id.as_deref(), Some("r1"));
    }
    // No reply: the receipt alone.
    let quiet = ChatTurn {
        reply: None,
        ..turn
    };
    let receipt = receipt_lines(&effects, "shop", |_| None, 0);
    let rows = chat_rows(&quiet, &effects, receipt);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.message.text != NO_ANSWER));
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
