//! Plan 50, P5.10: the project model from the chat. A note in the
//! developer's own words, saying a note is wrong, and leaving a check out of
//! the open question; their receipts and Undo, over plan 25's functions.

use std::collections::{BTreeMap, BTreeSet};

use crate::doppel::effects::*;
use crate::doppel::knowledge::{Probe, ProbeStatus};
use crate::doppel::model::{DoppelOp, DoppelOps, Ledger, MessageScope, ThreadMessage, ThreadRole};
use crate::doppel::origin::Origin;
use crate::doppel::situation::Situation;
use crate::doppel::understanding::checks::{
    CheckAnswer, CheckItem, CheckQuestion, PART_WRONG_PAUSED, answer_checks, open_check_question,
};
use crate::doppel::understanding::{
    Cite, Entry, EntryDraft, MAX_PER_SLOT, Part, ScopeFrom, Understanding, parse_slot,
};
use crate::usage::time::parse_rfc3339_ms;

const SEQ: u64 = 9;

/// Friday, 2026-12-04, noon UTC.
fn now() -> u64 {
    u64::try_from(parse_rfc3339_ms("2026-12-04T12:00:00Z").unwrap()).unwrap()
}

/// How the message reached doppel.
#[derive(Clone, Copy, Default)]
struct Sent {
    scope: MessageScope,
    pasted: bool,
    outside: bool,
}

fn ingest_as(ops: Vec<DoppelOp>, text: &str, l: &Ledger, sent: Sent) -> IngestResult {
    let situation = Situation::default();
    let watch_ok = |_: &str| false;
    let empty = Understanding::default();
    let f = IngestFacts {
        message_seq: SEQ,
        scope: sent.scope,
        project_name: "shop",
        pasted: sent.pasted,
        certainty: None,
        answered_card: None,
        answered_outside: sent.outside,
        rules: &[],
        watch_ok: &watch_ok,
        situation: &situation,
        offset_min: 0,
        about: None,
        message: text,
        // As the service fills it: nothing of the project under @all.
        understanding: if sent.scope == MessageScope::All {
            &empty
        } else {
            &l.understanding
        },
        probes: &l.knowledge.probes,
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

fn ingest(ops: Vec<DoppelOp>, text: &str, l: &Ledger) -> IngestResult {
    ingest_as(ops, text, l, Sent::default())
}

fn states(r: &IngestResult) -> Vec<EffectState> {
    r.effects.iter().map(|e| e.state).collect()
}

fn op(name: &str) -> DoppelOp {
    DoppelOp {
        op: name.into(),
        ..DoppelOp::default()
    }
}

fn note(slot: &str, quote: &str) -> DoppelOp {
    DoppelOp {
        kind: Some(slot.into()),
        note: Some(quote.into()),
        ..op("note")
    }
}

fn note_part(slot: &str, quote: &str, part: &str, sources: &[&str]) -> DoppelOp {
    DoppelOp {
        title: Some(part.into()),
        sources: Some(sources.iter().map(|s| (*s).to_string()).collect()),
        ..note(slot, quote)
    }
}

fn naming(name: &str, id: &str) -> DoppelOp {
    DoppelOp {
        id: Some(id.into()),
        ..op(name)
    }
}

fn message(text: &str) -> ThreadMessage {
    ThreadMessage {
        seq: SEQ,
        at_ms: now() - 1_000,
        role: ThreadRole::User,
        text: text.into(),
        ..ThreadMessage::default()
    }
}

/// Apply `e` as the turn (or, `clicked`, the answer to its question) does.
fn apply_to(e: &mut MessageEffect, l: &mut Ledger, clicked: bool) {
    let m = message("from the chat");
    let ctx = ApplyCtx {
        message: &m,
        clicked,
        offset_min: 0,
    };
    apply(e, l, &ctx, now());
}

fn fly_toml() -> Cite {
    Cite::File {
        path: "fly.toml".into(),
        line: 1,
        quote: "app = \"shop-web\"".into(),
        blob: "b1".into(),
    }
}

/// A part a study noted from the files.
fn model_part(l: &mut Ledger, slot: &str, provider: &str, name: &str, text: &str) -> String {
    l.understanding
        .add(
            EntryDraft {
                slot: parse_slot(slot).unwrap(),
                text: text.into(),
                absent: false,
                cites: vec![fly_toml()],
                part: Some(Part {
                    provider: provider.into(),
                    name: name.into(),
                    scope: BTreeMap::new(),
                    deployed: Some(true),
                }),
            },
            Origin::ModelFromProject,
            now() - 60_000,
        )
        .unwrap()
}

fn fly_part(l: &mut Ledger) -> String {
    model_part(
        l,
        "deploy.targets",
        "fly",
        "shop-web",
        "It runs on Fly as shop-web",
    )
}

/// A ledger whose study converged, so a check question can open.
fn converged() -> Ledger {
    let mut l = Ledger::default();
    l.understanding.round.converged_ms = now() - 3_600_000;
    l
}

/// A check the owner allowed on part `part`, before any question asked
/// about it.
fn allowed_check(id: &str, part: &str) -> Probe {
    Probe {
        id: id.into(),
        command: "curl -fsS https://shop.example.com/health".into(),
        purpose: "whether shop answers".into(),
        status: ProbeStatus::Allowed,
        part: Some(part.into()),
        ..Probe::default()
    }
}

fn asking(id: &str, key: &str, part: &str, label: &str) -> CheckQuestion {
    CheckQuestion {
        id: id.into(),
        items: vec![CheckItem {
            key: key.into(),
            part: part.into(),
            label: label.into(),
            command: "fly status -a shop-web".into(),
            ..CheckItem::default()
        }],
        asked_ms: now() - 1_000,
        first: false,
    }
}

fn the_entry(e: &MessageEffect) -> Entry {
    serde_json::from_value(e.after.clone().expect("an entry after")).unwrap()
}

fn line(e: &MessageEffect) -> String {
    receipt_lines(std::slice::from_ref(e), "shop", |_| None, 0).join("\n")
}

#[test]
fn a_note_keeps_only_the_developers_own_words() {
    let l = Ledger::default();
    let text = "FYI: It's monitored in   Sentry, project web.";
    let r = ingest(
        vec![note(
            "observe.monitoring",
            "\"it's monitored in sentry, project web\"",
        )],
        text,
        &l,
    );
    assert_eq!(states(&r), [EffectState::Applied]);
    let Effect::Note { slot, text, part } = &r.effects[0].effect else {
        panic!("{r:?}");
    };
    assert_eq!(slot, "observe.monitoring");
    // As the message spells it, whitespace collapsed.
    assert_eq!(text, "It's monitored in Sentry, project web");
    assert!(part.is_none());

    // A paraphrase is not their words.
    let r = ingest(
        vec![note("observe.monitoring", "They use Sentry for monitoring")],
        text,
        &l,
    );
    assert_eq!(states(&r), [EffectState::Refused]);
    assert_eq!(r.effects[0].note.as_deref(), Some(NOT_OWN_WORDS));
    assert_eq!(line(&r.effects[0]), NOT_OWN_WORDS);
    let Effect::Note { text, .. } = &r.effects[0].effect else {
        panic!()
    };
    assert!(text.is_empty(), "nothing the model wrote is kept");

    // No such slot: nothing is noted and they get an answer.
    let r = ingest(vec![note("observe.vibes", "monitored in Sentry")], text, &l);
    assert!(r.effects.is_empty());
    assert!(r.wants_reply);

    assert_eq!(own_words("it is on fly", "on"), None);
    assert_eq!(
        own_words(&"word ".repeat(80), &"word ".repeat(50)),
        None,
        "over 240 characters"
    );
    assert_eq!(
        own_words("it is on fly", "IS ON"),
        Some("is on".to_string())
    );
}

#[test]
fn a_note_part_needs_its_name_and_values_in_the_message() {
    let l = Ledger::default();
    let text = "it's monitored in Sentry, project web";
    let r = ingest(
        vec![note_part(
            "observe.monitoring",
            "monitored in Sentry, project web",
            "sentry:web",
            &[],
        )],
        text,
        &l,
    );
    assert_eq!(states(&r), [EffectState::Applied]);
    let Effect::Note { part: Some(p), .. } = &r.effects[0].effect else {
        panic!("{r:?}");
    };
    assert_eq!((p.provider.as_str(), p.name.as_str()), ("sentry", "web"));

    // A name that is not in the message.
    let r = ingest(
        vec![note_part(
            "observe.monitoring",
            "monitored in Sentry, project web",
            "sentry:web-prod",
            &[],
        )],
        text,
        &l,
    );
    assert_eq!(states(&r), [EffectState::Refused]);
    assert_eq!(
        r.effects[0].note.as_deref(),
        Some("Not noted: `web-prod` is not in your message, and I do not guess names.")
    );

    // A name found only inside a longer word.
    for text in [
        "it is monitored in Sentry under webapp",
        "Sentry for web.app",
    ] {
        let quote = text.split(' ').take(3).collect::<Vec<_>>().join(" ");
        let r = ingest(
            vec![note_part("observe.monitoring", &quote, "sentry:web", &[])],
            text,
            &l,
        );
        assert_eq!(states(&r), [EffectState::Refused], "{text}");
        assert_eq!(r.effects[0].note, Some(not_in_message("web")), "{text}");
    }

    // A resource group they did not write, then one they did.
    let r = ingest(
        vec![note_part(
            "deploy.targets",
            "it runs as App Service web-ai",
            "azure_web_app:web-ai",
            &["resource_group=rg-web"],
        )],
        "it runs as App Service web-ai",
        &l,
    );
    assert_eq!(r.effects[0].note, Some(not_in_message("rg-web")));
    let r = ingest(
        vec![note_part(
            "deploy.targets",
            "it runs as App Service web-ai in rg-web",
            "azure_web_app:web-ai",
            &["resource_group=rg-web", "no equals sign here"],
        )],
        "it runs as App Service web-ai in rg-web.",
        &l,
    );
    assert_eq!(states(&r), [EffectState::Applied]);
    let Effect::Note { part: Some(p), .. } = &r.effects[0].effect else {
        panic!("{r:?}");
    };
    assert_eq!(p.scope["resource_group"].value, "rg-web");
    assert_eq!(
        p.scope["resource_group"].from,
        ScopeFrom::Message { seq: SEQ }
    );

    // A slot that takes no part keeps the words and drops the part.
    let r = ingest(
        vec![note_part(
            "product.what",
            "monitored in Sentry, project web",
            "sentry:web-prod",
            &["resource_group=nowhere"],
        )],
        text,
        &l,
    );
    assert_eq!(states(&r), [EffectState::Applied]);
    let Effect::Note { part, text, .. } = &r.effects[0].effect else {
        panic!()
    };
    assert!(part.is_none());
    assert_eq!(text, "monitored in Sentry, project web");

    assert!(said_in("Sentry, project web", "web"));
    assert!(said_in("it is in rg-web.", "rg-web"));
    assert!(said_in("web: up", "web"));
    assert!(!said_in("webapp", "web"));
    assert!(!said_in("web.app", "web"));
    assert!(!said_in("the x/web path", "web"));
    assert!(!said_in("Sentry, project Web", "web"), "letter case counts");
    assert!(!said_in("anything", ""));
}

#[test]
fn a_note_from_pasted_or_outside_text_waits_for_a_click() {
    let l = Ledger::default();
    let text = "it's monitored in Sentry, project web";
    let ops = || {
        vec![note_part(
            "observe.monitoring",
            "monitored in Sentry, project web",
            "sentry:web",
            &[],
        )]
    };
    assert_eq!(states(&ingest(ops(), text, &l)), [EffectState::Applied]);
    for sent in [
        Sent {
            pasted: true,
            ..Sent::default()
        },
        Sent {
            outside: true,
            ..Sent::default()
        },
    ] {
        let r = ingest_as(ops(), text, &l, sent);
        assert_eq!(states(&r), [EffectState::Awaiting]);
        let e = &r.effects[0];
        assert!(e.asked);
        assert_eq!(
            question_text(e, "shop", |_| None, 0),
            format!(
                "Note for shop, {}: \"monitored in Sentry, project web\" (Sentry `web`)?",
                slot_missing("observe.monitoring")
            )
        );
        let labels: Vec<String> = choices(e, "shop").into_iter().map(|c| c.label).collect();
        assert_eq!(labels, ["Note it", "Don't"]);
    }
}

#[test]
fn a_note_is_typed_and_cites_the_message() {
    let mut l = Ledger::default();
    let text = "it runs as App Service web-ai in rg-web.";
    let r = ingest(
        vec![note_part(
            "deploy.targets",
            "it runs as App Service web-ai in rg-web",
            "azure_web_app:web-ai",
            &["resource_group=rg-web"],
        )],
        text,
        &l,
    );
    let mut e = r.effects[0].clone();
    apply_to(&mut e, &mut l, false);
    assert_eq!(e.state, EffectState::Applied, "{e:?}");
    assert!(e.before.is_none());
    let entry = the_entry(&e);
    let stored = l.understanding.entry(&entry.id).expect("noted");
    assert_eq!(stored.origin, Origin::DeveloperTyped);
    assert_eq!(stored.cites, [Cite::Message { seq: SEQ }]);
    assert_eq!(stored.text, "it runs as App Service web-ai in rg-web");
    let part = stored.part.as_ref().unwrap();
    assert_eq!(part.name, "web-ai");
    assert!(
        part.scope
            .values()
            .all(|v| v.from == ScopeFrom::Message { seq: SEQ })
    );
    assert_eq!(
        line(&e),
        format!(
            "Noted for shop, {}: \"it runs as App Service web-ai in rg-web\" (Azure App Service `web-ai`)",
            slot_missing("deploy.targets")
        )
    );
    assert_eq!(
        view(&e, "shop", |_| None, 0).undo_label.as_deref(),
        Some("Undo: forget \"it runs as App Service web-ai in rg-web\"")
    );
}

#[test]
fn saying_an_entry_is_wrong_always_asks_and_undo_brings_it_back() {
    let mut l = Ledger::default();
    let id = fly_part(&mut l);
    l.knowledge.probes.push(allowed_check("c1", &id));
    l.understanding.question = Some(asking("q1", "c2", &id, "whether shop-web answers"));
    let text = "that is wrong, we left Fly";

    let r = ingest(vec![naming("wrong", &id)], text, &l);
    assert_eq!(states(&r), [EffectState::Awaiting], "always asks");
    let mut e = r.effects[0].clone();
    assert_eq!(
        e.effect,
        Effect::Wrong {
            entry_id: id.clone(),
            text: "It runs on Fly as shop-web".into(),
            pauses: true,
        }
    );
    assert_eq!(
        question_text(&e, "shop", |_| None, 0),
        "Forget this from how I understand shop? \"It runs on Fly as shop-web\" \
         The checks built from it would pause."
    );
    let labels: Vec<String> = choices(&e, "shop").into_iter().map(|c| c.label).collect();
    assert_eq!(labels, ["Forget it", "Keep it"]);

    // Their click goes through `Ledger::wrong_entry`.
    apply_to(&mut e, &mut l, true);
    assert_eq!(e.state, EffectState::Applied, "{e:?}");
    assert!(l.understanding.entry(&id).is_none());
    assert!(l.understanding.rejected.contains_key(&id));
    assert_eq!(
        l.knowledge.probes[0].paused.as_deref(),
        Some(PART_WRONG_PAUSED)
    );
    assert_eq!(
        l.knowledge.probes[0].status,
        ProbeStatus::Allowed,
        "paused, not removed"
    );
    assert!(l.understanding.question.is_none(), "its item left");
    assert_eq!(
        line(&e),
        "Forgot: \"It runs on Fly as shop-web\" The checks built from it are paused; \
         Undo resumes them."
    );
    assert_eq!(
        view(&e, "shop", |_| None, 0).undo_label.as_deref(),
        Some("Undo: bring back \"It runs on Fly as shop-web\"")
    );

    // Undo goes through `Ledger::restore_entry`.
    let again = e.clone();
    undo(&mut e, &mut l, now()).unwrap();
    assert_eq!(e.state, EffectState::Undone);
    assert!(l.understanding.entry(&id).is_some());
    assert!(!l.understanding.rejected.contains_key(&id));
    assert_eq!(l.knowledge.probes[0].paused, None, "resumed");
    // Once an entry with that id is back, Undo is refused.
    let mut again = again;
    assert_eq!(
        undo(&mut again, &mut l, now()),
        Err(UNDO_CHANGED.to_string())
    );

    // And when the slot filled up since.
    let mut l = Ledger::default();
    let id = fly_part(&mut l);
    let r = ingest(vec![naming("wrong", &id)], text, &l);
    let mut e = r.effects[0].clone();
    apply_to(&mut e, &mut l, true);
    assert_eq!(e.state, EffectState::Applied);
    for n in 0..MAX_PER_SLOT {
        l.understanding
            .note_from_owner(
                "deploy.targets",
                &format!("It also runs on server {n}"),
                None,
                20 + n as u64,
                now(),
            )
            .unwrap();
    }
    assert_eq!(undo(&mut e, &mut l, now()), Err(UNDO_CHANGED.to_string()));
    assert!(l.understanding.entry(&id).is_none());

    // A note gone before the click.
    let mut l = Ledger::default();
    let id = fly_part(&mut l);
    let mut e = ingest(vec![naming("wrong", &id)], text, &l).effects[0].clone();
    l.understanding.entries.clear();
    apply_to(&mut e, &mut l, true);
    assert_eq!(e.state, EffectState::Refused);
    assert_eq!(e.note.as_deref(), Some(NOTE_GONE));
}

#[test]
fn undoing_a_note_goes_through_unnote_entry() {
    let mut l = converged();
    let text = "it runs on Fly as shop-web";
    let r = ingest(
        vec![note_part("deploy.targets", text, "fly:shop-web", &[])],
        text,
        &l,
    );
    let mut e = r.effects[0].clone();
    apply_to(&mut e, &mut l, false);
    assert_eq!(e.state, EffectState::Applied, "{e:?}");
    let id = the_entry(&e).id;

    // The next question asks about it, the owner allows that check, and a
    // later question asks about it again.
    let q = open_check_question(&mut l, false, now()).expect("a question from the note's part");
    assert!(q.items.iter().any(|i| i.part == id));
    answer_checks(&mut l, &q.id, CheckAnswer::Allow, now()).unwrap();
    let allowed: Vec<String> = l
        .knowledge
        .probes
        .iter()
        .filter(|p| p.part.as_deref() == Some(id.as_str()) && p.status == ProbeStatus::Allowed)
        .map(|p| p.id.clone())
        .collect();
    assert_eq!(allowed.len(), 1);
    l.understanding.question = Some(asking("q2", "c9", &id, "whether shop-web answers"));

    // The freshness check touching it does not count as a change.
    if let Some(entry) = l.understanding.entries.iter_mut().find(|x| x.id == id) {
        entry.seen_ms += 5;
    }
    undo(&mut e, &mut l, now()).unwrap();
    assert!(l.understanding.entry(&id).is_none());
    assert!(
        l.understanding.question.is_none(),
        "its item left the question"
    );
    let check = l
        .knowledge
        .probes
        .iter()
        .find(|p| p.id == allowed[0])
        .unwrap();
    assert_eq!(check.paused.as_deref(), Some(PART_WRONG_PAUSED));
    assert!(
        !l.understanding.rejected.contains_key(&id),
        "undoing a note is not saying it is wrong"
    );

    // An entry changed since is left alone.
    let mut l = Ledger::default();
    let mut e = ingest(
        vec![note_part("deploy.targets", text, "fly:shop-web", &[])],
        text,
        &l,
    )
    .effects[0]
        .clone();
    apply_to(&mut e, &mut l, false);
    let id = the_entry(&e).id;
    l.understanding
        .entries
        .iter_mut()
        .find(|x| x.id == id)
        .unwrap()
        .text = "It runs on Fly as shop-web, in two regions".into();
    assert_eq!(undo(&mut e, &mut l, now()), Err(UNDO_CHANGED.to_string()));
    assert!(l.understanding.entry(&id).is_some());

    // A note merged into an entry from the files puts that entry back as it
    // was.
    let mut l = Ledger::default();
    let id = model_part(
        &mut l,
        "deploy.targets",
        "azure_web_app",
        "web-ai",
        "It runs as App Service web-ai",
    );
    let was = l.understanding.entry(&id).unwrap().clone();
    let text = "web-ai is in rg-web";
    let mut e = ingest(
        vec![note_part(
            "deploy.targets",
            text,
            "azure_web_app:web-ai",
            &["resource_group=rg-web"],
        )],
        text,
        &l,
    )
    .effects[0]
        .clone();
    apply_to(&mut e, &mut l, false);
    assert_eq!(e.state, EffectState::Applied, "{e:?}");
    assert_eq!(the_entry(&e).id, id, "merged");
    assert!(e.before.is_some());
    assert!(
        l.understanding
            .entry(&id)
            .unwrap()
            .part
            .as_ref()
            .unwrap()
            .scope["resource_group"]
            .value
            == "rg-web"
    );
    undo(&mut e, &mut l, now()).unwrap();
    assert_eq!(l.understanding.entry(&id), Some(&was));
}

#[test]
fn leaving_out_a_check_applies_at_once_and_undo_puts_it_back_while_the_question_is_open() {
    let mut l = converged();
    fly_part(&mut l);
    let q = open_check_question(&mut l, false, now()).expect("a question");
    let item = q.items[0].clone();
    let text = "not the fly one";

    let r = ingest(vec![naming("leave_out", &item.key)], text, &l);
    assert_eq!(states(&r), [EffectState::Applied], "no click needed");
    let mut e = r.effects[0].clone();
    assert_eq!(
        e.effect,
        Effect::LeaveOut {
            question_id: q.id.clone(),
            key: item.key.clone(),
            label: item.label.clone(),
        }
    );
    apply_to(&mut e, &mut l, false);
    assert_eq!(e.state, EffectState::Applied);
    let left = |l: &Ledger| l.understanding.question.as_ref().unwrap().items[0].left_out;
    assert!(left(&l));
    assert_eq!(
        line(&e),
        format!("Left out of the checks I asked about: {}.", item.label)
    );
    assert_eq!(
        view(&e, "shop", |_| None, 0).undo_label,
        Some(format!("Undo: ask about {} again", item.label))
    );
    undo(&mut e, &mut l, now()).unwrap();
    assert!(!left(&l), "back in the question");

    // Once the question is answered, Undo is refused.
    let mut e = ingest(vec![naming("leave_out", &item.key)], text, &l).effects[0].clone();
    apply_to(&mut e, &mut l, false);
    answer_checks(&mut l, &q.id, CheckAnswer::NotThese, now()).unwrap();
    assert_eq!(undo(&mut e, &mut l, now()), Err(UNDO_CHANGED.to_string()));

    // A question answered between the reading and the commit.
    let mut l = converged();
    fly_part(&mut l);
    let q = open_check_question(&mut l, false, now()).unwrap();
    let mut e = ingest(vec![naming("leave_out", &q.items[0].key)], text, &l).effects[0].clone();
    answer_checks(&mut l, &q.id, CheckAnswer::Allow, now()).unwrap();
    apply_to(&mut e, &mut l, false);
    assert_eq!(e.state, EffectState::Refused);
    assert_eq!(e.note.as_deref(), Some(QUESTION_ANSWERED));
    assert_eq!(line(&e), QUESTION_ANSWERED);
}

#[test]
fn leave_out_and_wrong_name_only_what_was_listed() {
    let mut l = converged();
    let id = fly_part(&mut l);
    // No open question.
    let r = ingest(vec![naming("leave_out", "c1")], "not that one", &l);
    assert!(r.effects.is_empty());
    assert!(r.wants_reply);

    let q = open_check_question(&mut l, false, now()).unwrap();
    // A key the question does not have.
    let r = ingest(vec![naming("leave_out", "c-unknown")], "not that one", &l);
    assert!(r.effects.is_empty());
    assert!(r.wants_reply);
    // One already left out.
    l.understanding.question.as_mut().unwrap().items[0].left_out = true;
    let r = ingest(
        vec![naming("leave_out", &q.items[0].key)],
        "not that one",
        &l,
    );
    assert!(r.effects.is_empty());
    assert!(r.wants_reply);

    // An entry that is not there.
    let r = ingest(vec![naming("wrong", "u000000")], "that is wrong", &l);
    assert!(r.effects.is_empty());
    assert!(r.wants_reply);
    let r = ingest(vec![naming("wrong", &id)], "that is wrong", &l);
    assert_eq!(r.effects.len(), 1);
    assert!(!r.wants_reply);
}

/// What only a click may change: which checks are allowed (and running),
/// the open question, and the study.
#[derive(Debug, PartialEq, Eq)]
struct Gated {
    allowed: BTreeSet<String>,
    lookups_allowed: BTreeSet<String>,
    last_question_ms: u64,
    round: crate::doppel::understanding::StudyRound,
    restudy: BTreeSet<crate::doppel::understanding::LifeStage>,
    fresh_at_ms: u64,
}

fn gated(l: &Ledger) -> Gated {
    Gated {
        allowed: l
            .knowledge
            .probes
            .iter()
            .filter(|p| p.status == ProbeStatus::Allowed)
            .map(|p| p.id.clone())
            .collect(),
        lookups_allowed: l
            .understanding
            .lookups
            .iter()
            .filter(|x| x.allowed_ms > 0)
            .map(|x| x.id.clone())
            .collect(),
        last_question_ms: l.understanding.last_question_ms,
        round: l.understanding.round.clone(),
        restudy: l.understanding.restudy.clone(),
        fresh_at_ms: l.understanding.fresh_at_ms,
    }
}

fn running(l: &Ledger) -> BTreeSet<String> {
    l.knowledge
        .probes
        .iter()
        .filter(|p| p.status == ProbeStatus::Allowed && p.paused.is_none())
        .map(|p| p.id.clone())
        .collect()
}

#[test]
fn no_chat_effect_allows_a_check_opens_a_question_or_starts_a_study() {
    let mut l = converged();
    let id = fly_part(&mut l);
    l.knowledge.probes.push(allowed_check("c1", &id));
    let q = open_check_question(&mut l, false, now()).expect("a question");
    let question_id = q.id.clone();
    let before = gated(&l);
    let running_before = running(&l);
    let text = "it's monitored in Sentry, project web. that is wrong, we left Fly. \
                not the fly one. stop flagging lint. look into the build";

    let mut ops = vec![
        note_part(
            "observe.monitoring",
            "monitored in Sentry, project web",
            "sentry:web",
            &[],
        ),
        naming("wrong", &id),
        naming("leave_out", &q.items[0].key),
        DoppelOp {
            kind: Some("less".into()),
            note: Some("stop flagging lint".into()),
            ..op("instruction")
        },
    ];
    let mut effects = ingest(ops.clone(), text, &l).effects;
    ops = vec![
        DoppelOp {
            title: Some("Look into the build".into()),
            mode: Some("research".into()),
            ..op("task")
        },
        DoppelOp {
            mode: Some("observe".into()),
            ..op("ask")
        },
        DoppelOp {
            note: Some("Ship the importer".into()),
            ..op("focus")
        },
    ];
    effects.extend(ingest(ops, text, &l).effects);
    let kinds: BTreeSet<String> = effects.iter().map(MessageEffect::kind).collect();
    for kind in [
        "note",
        "wrong",
        "leave_out",
        "instruction",
        "task",
        "start",
        "ask",
        "focus",
    ] {
        assert!(kinds.contains(kind), "{kind}: {effects:?}");
    }

    let check = |l: &Ledger, what: &str| {
        assert_eq!(gated(l), before, "{what}");
        assert!(running(l).is_subset(&running_before), "{what}");
        assert!(
            l.understanding
                .question
                .as_ref()
                .is_none_or(|q| q.id == question_id),
            "{what}: no question opened"
        );
    };
    for e in &mut effects {
        if e.state == EffectState::Awaiting {
            e.state = EffectState::Applied;
        }
        apply_to(e, &mut l, true);
        check(&l, &format!("apply {}", e.kind()));
    }
    for e in effects.iter_mut().rev() {
        let _ = undo(e, &mut l, now());
        check(&l, &format!("undo {}", e.kind()));
    }
    // Undo of `wrong` resumed exactly what that `wrong` paused.
    assert_eq!(running(&l), running_before);
}

#[test]
fn the_effect_view_is_camel_case_on_the_wire() {
    let l = Ledger::default();
    let text = "it's monitored in Sentry, project web";
    let mut e = ingest(
        vec![note(
            "observe.monitoring",
            "monitored in Sentry, project web",
        )],
        text,
        &l,
    )
    .effects[0]
        .clone();
    e.receipt_seq = Some(SEQ + 1);
    let wire = serde_json::to_value(view(&e, "shop", |_| None, 0)).unwrap();
    let mut keys: Vec<&str> = wire
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "choices",
            "id",
            "itemId",
            "kind",
            "line",
            "messageSeq",
            "ord",
            "outcome",
            "receiptSeq",
            "state",
            "undoLabel"
        ]
    );
    assert_eq!(wire["kind"], "note");
    assert_eq!(wire["state"], "applied");
}
