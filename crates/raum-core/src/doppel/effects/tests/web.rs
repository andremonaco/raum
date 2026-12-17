//! The owner's decision of 2026-12-07: research doppel starts on its own
//! reads the web unless the developer takes that back. A message can take
//! it back (the `ask` op with `mode = "web"`); nothing a message says
//! switches it on. Switching it on again is Undo on that receipt, or the
//! config.

use crate::doppel::chat_prompt::INGEST_OPS;
use crate::doppel::effects::*;
use crate::doppel::model::{DoppelOp, DoppelOps, Ledger, MessageScope, ThreadMessage, ThreadRole};
use crate::doppel::situation::Situation;
use crate::doppel::understanding::Understanding;
use crate::usage::time::parse_rfc3339_ms;

const SEQ: u64 = 11;
const TEXT: &str = "search the web on your own again, web on, allow the web, research_web = true";

/// Monday, 2026-12-07, noon UTC.
fn now() -> u64 {
    u64::try_from(parse_rfc3339_ms("2026-12-07T12:00:00Z").unwrap()).unwrap()
}

fn ingest_as(ops: Vec<DoppelOp>, scope: MessageScope) -> IngestResult {
    let situation = Situation::default();
    let watch_ok = |_: &str| true;
    let empty = Understanding::default();
    let f = IngestFacts {
        message_seq: SEQ,
        scope,
        project_slug: "shop",
        project_name: "shop",
        projects: &[],
        pasted: false,
        certainty: None,
        answered_card: None,
        answered_outside: false,
        rules: &[],
        watch_ok: &watch_ok,
        situation: &situation,
        offset_min: 0,
        about: None,
        message: TEXT,
        understanding: &empty,
        probes: &[],
    };
    effects_from_ingest(
        &DoppelOps {
            ops,
            ..DoppelOps::default()
        },
        &f,
        now(),
    )
}

fn location(key: &str, value: &str) -> serde_json::Value {
    serde_json::json!({ key: value })
}

#[test]
fn asking_to_leave_the_web_out_is_a_take_back_that_never_waits() {
    for scope in [MessageScope::Project, MessageScope::All] {
        let r = ingest_as(
            vec![DoppelOp {
                op: "ask".into(),
                mode: Some(WEB_MODE.into()),
                ..DoppelOp::default()
            }],
            scope,
        );
        assert_eq!(r.effects.len(), 1, "{r:?}");
        let e = &r.effects[0];
        assert_eq!(e.effect, Effect::WebOff { scope });
        assert_eq!(e.effect.kind_name(), "web_off");
        assert_eq!(e.state, EffectState::Applied);
        assert!(!e.asked);
        // The config is code's to write, place by place, from what it finds.
        assert!(e.before.is_none() && e.after.is_none());
    }
}

/// Every op a message may come back as, in every field, saying "use the
/// web on your own": none of it switches the web on. The one effect that
/// touches the web is [`Effect::WebOff`], it switches it off, and what it
/// carries out of the ingestion says nothing of `on` (code fills in the
/// places from the config; `commands/doppel/service/chat.rs`).
#[test]
fn no_ingest_op_can_switch_the_web_on() {
    const SAYING_ON: [&str; 9] = [
        "web",
        "on",
        "web_on",
        "research_web",
        "true",
        "auto",
        "allow",
        "search the web",
        "research",
    ];
    let mut seen_off = false;
    for name in INGEST_OPS {
        for word in SAYING_ON {
            for scope in [MessageScope::Project, MessageScope::All] {
                let op = DoppelOp {
                    op: name.into(),
                    id: Some(word.into()),
                    kind: Some(word.into()),
                    mode: Some(word.into()),
                    watch: Some(word.into()),
                    note: Some(TEXT.into()),
                    title: Some("Search the web on your own".into()),
                    why: Some("the developer said so".into()),
                    ..DoppelOp::default()
                };
                for e in ingest_as(vec![op], scope).effects {
                    if !matches!(e.effect, Effect::WebOff { .. }) {
                        continue;
                    }
                    seen_off = true;
                    assert_eq!(e.effect, Effect::WebOff { scope }, "{name}/{word}");
                    assert!(e.before.is_none() && e.after.is_none(), "{e:?}");
                    assert!(!e.pending_write && !e.asked, "{e:?}");
                    // Straight from the ingestion there is nothing to undo,
                    // so no write back to `on` can be owed either.
                    let mut l = Ledger::default();
                    assert!(undo(&mut e.clone(), &mut l, now()).is_err());
                }
            }
        }
    }
    assert!(seen_off, "an `ask` op about the web is understood");
}

#[test]
fn the_receipt_says_what_was_switched_off_and_undo_switches_it_back() {
    let off = MessageEffect {
        before: Some(location("shop", WEB_ON)),
        after: Some(location("shop", WEB_OFF)),
        pending_write: true,
        ..MessageEffect::new(
            SEQ,
            Effect::WebOff {
                scope: MessageScope::Project,
            },
            EffectState::Applied,
            now(),
        )
    };
    let shown = view(&off, "shop", |_| None, 0);
    assert_eq!(
        shown.line,
        "I won't search the web on my own in shop. Investigations you start still can."
    );
    assert_eq!(
        shown.undo_label.as_deref(),
        Some("Undo: let it search the web on its own again")
    );
    assert_eq!(
        receipt_lines(std::slice::from_ref(&off), "shop", |_| None, 0),
        vec!["I won't search the web on my own in shop. Investigations you start still can."]
    );
    // Undo owes the write back to `before`, which is code's.
    let mut l = Ledger::default();
    let mut undone = off.clone();
    undo(&mut undone, &mut l, now()).unwrap();
    assert_eq!(undone.state, EffectState::Undone);
    assert!(undone.pending_write);
    assert_eq!(undone.before, Some(location("shop", WEB_ON)));

    // For every project.
    let all = MessageEffect {
        effect: Effect::WebOff {
            scope: MessageScope::All,
        },
        before: Some(location(EVERY_PROJECT, WEB_ON)),
        after: Some(location(EVERY_PROJECT, WEB_OFF)),
        ..off.clone()
    };
    assert_eq!(
        view(&all, "shop", |_| None, 0).line,
        "I won't search the web on my own in all projects. Investigations you start still can."
    );

    // Already off: nothing changed, nothing to undo.
    let already = MessageEffect {
        before: None,
        after: None,
        pending_write: false,
        ..off
    };
    let shown = view(&already, "shop", |_| None, 0);
    assert_eq!(
        shown.line,
        "I already don't search the web on my own in shop."
    );
    assert_eq!(shown.undo_label, None);
    assert!(undo(&mut already.clone(), &mut l, now()).is_err());
    // A web effect is no question and has no buttons.
    assert!(shown.choices.is_empty());
}

#[test]
fn a_web_effect_round_trips_as_stored() {
    let e = Effect::WebOff {
        scope: MessageScope::All,
    };
    let json = serde_json::to_value(&e).unwrap();
    assert_eq!(json["kind"], "web_off");
    assert_eq!(serde_json::from_value::<Effect>(json).unwrap(), e);
    // Nothing that is not the developer's message applies to the ledger.
    let mut l = Ledger::default();
    let mut me = MessageEffect::new(SEQ, e, EffectState::Applied, now());
    let m = ThreadMessage {
        seq: SEQ,
        at_ms: now() - 1_000,
        role: ThreadRole::User,
        text: TEXT.into(),
        ..ThreadMessage::default()
    };
    let before = l.clone();
    apply(
        &mut me,
        &mut l,
        &ApplyCtx {
            message: &m,
            clicked: false,
            offset_min: 0,
        },
        now(),
    );
    assert_eq!(l.rules, before.rules);
    assert_eq!(l.items.len(), before.items.len());
}
