use serde_json::Value;

use super::*;
use crate::doppel::model::DoppelItem;

fn entry(seq: u64, kind: JournalKind, session: &str, key: Option<&str>) -> JournalEntry {
    JournalEntry {
        seq,
        at_ms: 1_000 + seq,
        kind,
        session: session.to_string(),
        key: key.map(str::to_string),
        text: format!("entry {seq}"),
        ..JournalEntry::default()
    }
}

fn turn(seq: u64) -> JournalEntry {
    entry(seq, JournalKind::Completed, "s1", None)
}

fn fact(seq: u64, watch: &str, key: &str) -> JournalEntry {
    entry(seq, JournalKind::Fact, watch, Some(key))
}

fn landed(id: &str) -> DoppelItem {
    DoppelItem {
        id: id.to_string(),
        title: format!("card {id}"),
        status: ItemStatus::Landed,
        ..DoppelItem::default()
    }
}

fn ledger_with(items: Vec<DoppelItem>) -> Ledger {
    Ledger {
        items,
        ..Ledger::default()
    }
}

fn op(kind: &str, id: Option<&str>, inputs: &[&str]) -> DoppelOp {
    DoppelOp {
        op: kind.to_string(),
        id: id.map(str::to_string),
        inputs: (!inputs.is_empty()).then(|| inputs.iter().map(|s| (*s).to_string()).collect()),
        ..DoppelOp::default()
    }
}

fn answer(ops: Vec<DoppelOp>) -> DoppelOps {
    DoppelOps {
        ops,
        ..DoppelOps::default()
    }
}

fn op_enum(schema: &Value) -> Vec<String> {
    schema["properties"]["ops"]["items"]["properties"]["op"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn look_inputs_number_journal_and_landed_cards_and_skip_user_messages() {
    let journal = vec![
        entry(41, JournalKind::Prompt, "s1", None),
        entry(42, JournalKind::UserMessage, "", None),
        turn(43),
        fact(44, "ci", "ci:main"),
    ];
    let urgent = vec![fact(60, "security_alerts", "security_alerts:7")];
    let ledger = ledger_with(vec![
        landed("ab12cd"),
        DoppelItem {
            id: "0f0f0f".into(),
            status: ItemStatus::Open,
            ..DoppelItem::default()
        },
    ]);
    let inputs = look_inputs(&[], &journal, &urgent, &ledger);
    let ids: Vec<&str> = inputs.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["j41", "j43", "j44", "j60", "c_ab12cd"]);
    assert!(inputs[1].finished_turn);
    assert_eq!(inputs[2].fact_key.as_deref(), Some("ci:main"));
    assert_eq!(inputs[2].watch.as_deref(), Some("ci"));
    assert_eq!(inputs[0].fact_key, None);
    assert_eq!(inputs[4].kind, InputKind::Landed);
    assert_eq!(inputs[4].item_id.as_deref(), Some("ab12cd"));
    assert!(
        inputs
            .iter()
            .all(|i| i.followed_by.is_none() && !i.unjudged)
    );

    // The windows are the prompt's.
    let many: Vec<JournalEntry> = (1..=60).map(turn).collect();
    let inputs = look_inputs(&[], &many, &[], &Ledger::default());
    assert_eq!(inputs.len(), MAX_JOURNAL_ENTRIES);
}

#[test]
fn unjudged_turns_become_inputs_marked_earlier() {
    let unjudged = vec![turn(5), turn(7)];
    let journal = vec![turn(7), turn(9)];
    let inputs = look_inputs(&unjudged, &journal, &[], &Ledger::default());
    let ids: Vec<(&str, bool)> = inputs.iter().map(|i| (i.id.as_str(), i.unjudged)).collect();
    // First, and a seq shown twice is one input.
    assert_eq!(ids, [("j5", true), ("j7", true), ("j9", false)]);
}

#[test]
fn the_schema_asks_for_ops_that_name_only_journal_ids() {
    let journal = vec![turn(41), fact(42, "ci", "ci:main")];
    let ledger = ledger_with(vec![landed("ab12cd")]);
    let inputs = look_inputs(&[], &journal, &[], &ledger);
    let schema = look_schema(&inputs, false);
    assert_eq!(schema["required"], serde_json::json!(["ops"]));
    assert!(schema["properties"].get("dispositions").is_none());
    // `inputs` names only journal ids; code fills `sources` and `watch`.
    let item = &schema["properties"]["ops"]["items"];
    assert_eq!(
        item["properties"]["inputs"]["items"]["enum"],
        serde_json::json!(["j41", "j42"])
    );
    let required: Vec<&str> = item["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(required.contains(&"inputs"));
    assert!(!required.contains(&"sources") && !required.contains(&"watch"));
    assert!(item["properties"].get("sources").is_none());
    assert!(schema["properties"].get("reply").is_none());
}

#[test]
fn what_a_look_did_is_read_from_its_ops() {
    let journal = [turn(41), turn(42), fact(43, "ci", "ci:main"), turn(44)];
    let ledger = ledger_with(vec![landed("ab12cd"), landed("ef34ab"), landed("0a0b0c")]);
    let inputs = look_inputs(&[], &journal, &[], &ledger);
    let ops = answer(vec![
        op("add", None, &["[j41]"]),
        // A card counts before a claim about the same turn.
        op("verify", Some("j41"), &[]),
        op("verify", Some("42"), &[]),
        // A watch report is no finished turn.
        op("verify", Some("j43"), &[]),
        op("resolve", Some("c_ab12cd"), &[]),
        op("reopen", Some("ef34ab"), &[]),
    ]);
    let did: Vec<(&str, Option<Disposition>)> = inputs
        .iter()
        .map(|i| (i.id.as_str(), disposition(&ops, i)))
        .collect();
    assert_eq!(
        did,
        [
            ("j41", Some(Disposition::NewCard)),
            ("j42", Some(Disposition::Followed)),
            ("j43", None),
            ("j44", None),
            ("c_ab12cd", Some(Disposition::Verified)),
            ("c_ef34ab", Some(Disposition::NotDone)),
            ("c_0a0b0c", None),
        ]
    );
    // A live duty follows an entry whatever the ops say.
    let mut followed = inputs[3].clone();
    followed.followed_by = Some("d1".into());
    assert_eq!(
        disposition(&DoppelOps::default(), &followed),
        Some(Disposition::Followed)
    );
    // Another op on the card, or a resolve of another card, is no verdict.
    let other = answer(vec![
        op("claim", Some("ab12cd"), &[]),
        op("resolve", Some("ffffff"), &[]),
        op("add", None, &["j99"]),
    ]);
    assert!(inputs.iter().all(|i| disposition(&other, i).is_none()));
}

#[test]
fn the_schema_without_inputs_is_valid() {
    let schema = look_schema(&[], true);
    assert_eq!(schema["required"], serde_json::json!(["ops"]));
    assert!(schema["properties"].get("dispositions").is_none());
    assert_eq!(
        schema["properties"]["ops"]["items"]["properties"]["inputs"],
        serde_json::json!({ "type": "null" })
    );
    // Only landed cards: still no journal id to list.
    let inputs = look_inputs(&[], &[], &[], &ledger_with(vec![landed("ab12cd")]));
    let schema = look_schema(&inputs, false);
    assert_eq!(
        schema["properties"]["ops"]["items"]["properties"]["inputs"],
        serde_json::json!({ "type": "null" })
    );
}

#[test]
fn the_schema_offers_escalate_only_when_allowed_and_never_chat_ops() {
    let inputs = look_inputs(&[], &[turn(1)], &[], &Ledger::default());
    let without = op_enum(&look_schema(&inputs, false));
    let with = op_enum(&look_schema(&inputs, true));
    assert!(!without.contains(&"escalate".to_string()));
    assert!(with.contains(&"escalate".to_string()));
    assert_eq!(without.len() + 1, with.len());
    for forbidden in [
        "know",
        "forget",
        "probe",
        "rule",
        "unrule",
        "ask",
        "lesson",
        "unlesson",
        "focus",
        "entry",
        "absent",
        "question",
        "instruction",
        "verdict",
        "task",
    ] {
        assert!(!with.contains(&forbidden.to_string()), "{forbidden}");
    }
    for needed in ["add", "claim", "resolve", "reopen", "retire", "verify"] {
        assert!(with.contains(&needed.to_string()), "{needed}");
    }
}

#[test]
fn an_op_the_look_was_not_offered_is_dropped() {
    let mut ops = DoppelOps {
        ops: [
            "add",
            "know",
            " Escalate ",
            "probe",
            "forget",
            "verify",
            "rule",
        ]
        .into_iter()
        .map(|kind| op(kind, None, &[]))
        .collect(),
        ..DoppelOps::default()
    };
    drop_unoffered(&mut ops);
    let kept: Vec<&str> = ops.ops.iter().map(|o| o.op.as_str()).collect();
    assert_eq!(kept, ["add", " Escalate ", "verify"]);
}

/// Every key under any `properties`, and every value of any `enum`.
fn sizes(v: &Value) -> (usize, usize) {
    match v {
        Value::Object(map) => {
            let mut props = 0;
            let mut enums = 0;
            for (key, value) in map {
                if key == "properties" {
                    props += value.as_object().map_or(0, serde_json::Map::len);
                }
                if key == "enum" {
                    enums += value.as_array().map_or(0, Vec::len);
                }
                let (p, e) = sizes(value);
                props += p;
                enums += e;
            }
            (props, enums)
        }
        Value::Array(items) => items
            .iter()
            .map(sizes)
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1)),
        _ => (0, 0),
    }
}

#[test]
fn the_schema_stays_inside_strict_mode_limits() {
    // The largest look: a full window of finished turns, every urgent
    // report, and a landed card in every live slot.
    let journal: Vec<JournalEntry> = (1..=60).map(turn).collect();
    let urgent: Vec<JournalEntry> = (100..120)
        .map(|seq| fact(seq, "ci", &format!("ci:run{seq}")))
        .collect();
    let max_open = crate::config::DEFAULT_DOPPEL_MAX_OPEN as usize * 2;
    let items: Vec<DoppelItem> = (0..max_open).map(|n| landed(&format!("{n:06x}"))).collect();
    let inputs = look_inputs(&[], &journal, &urgent, &ledger_with(items));
    assert_eq!(
        inputs.len(),
        MAX_JOURNAL_ENTRIES + MAX_URGENT_JOURNAL_ENTRIES + max_open
    );
    let (properties, enum_values) = sizes(&look_schema(&inputs, true));
    assert!(properties < 100, "{properties} properties");
    assert!(enum_values < 500, "{enum_values} enum values");
}

#[test]
fn fill_from_inputs_derives_sources_and_watch_but_not_from_ideas() {
    let journal = vec![
        fact(41, "ci", "ci:main"),
        fact(42, "ci", "ci:release"),
        fact(43, "ideas", "ideas:report"),
        turn(44),
        fact(45, "security_alerts", "security_alerts:9"),
    ];
    let ledger = ledger_with(vec![landed("ab12cd")]);
    let inputs = look_inputs(&[], &journal, &[], &ledger);
    let mut ops = answer(vec![
        // Two CI reports: both keys, one watch.
        DoppelOp {
            watch: Some("made-up".into()),
            sources: Some(vec!["made-up:1".into()]),
            ..op("add", None, &["j41", "[j42]", "j99"])
        },
        // An idea: its watch, never its key.
        op("add", None, &["43"]),
        // A turn and an alert: no shared watch, the alert's key.
        op("add", None, &["j44", "j45"]),
        // Lists nothing it was shown.
        DoppelOp {
            watch: Some("ci".into()),
            ..op("add", None, &["j99"])
        },
        op("resolve", Some("c_ab12cd"), &[]),
        op("claim", Some("ab12cd"), &[]),
    ]);
    fill_from_inputs(&inputs, &mut ops);
    let o = &ops.ops;
    assert_eq!(
        o[0].sources.as_deref(),
        Some(&["ci:main".to_string(), "ci:release".to_string()][..])
    );
    assert_eq!(o[0].watch.as_deref(), Some("ci"));
    assert_eq!(
        o[0].inputs.as_deref(),
        Some(&["j41".to_string(), "j42".to_string()][..])
    );
    assert_eq!(o[1].sources, None);
    assert_eq!(o[1].watch.as_deref(), Some("ideas"));
    assert_eq!(
        o[2].sources.as_deref(),
        Some(&["security_alerts:9".to_string()][..])
    );
    assert_eq!(o[2].watch.as_deref(), Some("security_alerts"));
    assert_eq!(
        (
            o[3].sources.clone(),
            o[3].watch.clone(),
            o[3].inputs.clone()
        ),
        (None, None, None)
    );
    assert_eq!(o[4].id.as_deref(), Some("ab12cd"));
    assert_eq!(o[5].id.as_deref(), Some("ab12cd"));
}

#[test]
fn answers_with_or_without_decisions_parse() {
    let old: DoppelOps = serde_json::from_str(
        r#"{"reply": null, "ops": [{"op": "add", "title": "t", "why": "w", "kind": "gap",
            "evidence": ["a.rs:1"], "prompt": "p", "id": null, "worktree": null,
            "session": null, "note": null, "mode": null, "watch": "ci", "sources": ["ci:main"]}]}"#,
    )
    .unwrap();
    assert_eq!(old.ops[0].inputs, None);
    let written = serde_json::to_value(&old).unwrap();
    assert!(written["ops"][0].get("inputs").is_none());
    // An answer to a prompt that still asked for decisions: they are
    // ignored, its ops are read.
    let decided: DoppelOps = serde_json::from_str(
        r#"{"dispositions": {"j41": "new_card"}, "ops": [{"op": "add", "inputs": ["j41"]}]}"#,
    )
    .unwrap();
    assert_eq!(
        decided.ops[0].inputs.as_deref(),
        Some(&["j41".to_string()][..])
    );
    assert!(
        serde_json::to_value(&decided)
            .unwrap()
            .get("dispositions")
            .is_none()
    );
}

#[test]
fn only_a_turn_followed_on_a_claim_alone_waits_for_it() {
    let journal = [turn(41), turn(42), turn(43), turn(44)];
    let mut inputs = look_inputs(&[], &journal, &[], &Ledger::default());
    // Plan 60 sets this: a duty already follows the turn.
    inputs[2].followed_by = Some("d1".into());
    let ops = answer(vec![
        op("verify", Some("j41"), &[]),
        op("verify", Some("[j43]"), &[]),
        op("verify", Some("j44"), &[]),
        op("add", None, &["j44"]),
    ]);
    // j41 a claim alone; j42 nothing; j43 a duty; j44 a card.
    assert_eq!(followed_on_a_claim(&inputs, &ops), vec![41]);
}
