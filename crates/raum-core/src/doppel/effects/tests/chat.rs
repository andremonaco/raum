//! Plan 50, P5.2: a message's ingest, the confirmation rule, apply and
//! undo on the in-memory ledger, and the wording made from stored effects.

use crate::doppel::effects::*;
use crate::doppel::ledger::{ALREADY_ON_THE_LIST, RequestedTask};
use crate::doppel::model::{
    DismissReason, DoppelItem, DoppelOp, DoppelOps, EscalationMode, ItemKind, ItemStatus, Ledger,
    MessageScope, ReplyCertainty, Response, Rule, ThreadMessage, ThreadRole, WorkKind,
};
use crate::doppel::origin::Origin;
use crate::doppel::situation::{
    Commitment, CommitmentKind, EvidenceKind, FILES_SERVICE_ID, Focus, FocusEvidence, FocusSource,
    Situation, Support,
};
use crate::doppel::sources::is_source_id;
use crate::usage::time::parse_rfc3339_ms;

const KEY: &str = "sk-ant-api03-abcdefghijklmnop1234";
const SEQ: u64 = 7;

/// Friday, 2026-12-04, noon UTC.
fn now() -> u64 {
    u64::try_from(parse_rfc3339_ms("2026-12-04T12:00:00Z").unwrap()).unwrap()
}

fn op(name: &str) -> DoppelOp {
    DoppelOp {
        op: name.into(),
        ..DoppelOp::default()
    }
}

fn with(name: &str, note: &str) -> DoppelOp {
    DoppelOp {
        note: Some(note.into()),
        ..op(name)
    }
}

fn instruction(lean: Option<&str>, text: &str) -> DoppelOp {
    DoppelOp {
        kind: lean.map(str::to_string),
        ..with("instruction", text)
    }
}

/// What code knows about the message, owned.
#[derive(Default)]
struct Given {
    scope: MessageScope,
    pasted: bool,
    certainty: Option<ReplyCertainty>,
    card: Option<DoppelItem>,
    outside: bool,
    rules: Vec<(String, String, Option<String>)>,
    situation: Situation,
    about: Option<String>,
    /// The message as stored; a note keeps only words found in it.
    message: String,
    understanding: crate::doppel::understanding::Understanding,
    probes: Vec<crate::doppel::knowledge::Probe>,
    /// Every project doppel is on.
    projects: Vec<ProjectRef>,
}

fn ingest(ops: Vec<DoppelOp>, g: &Given) -> IngestResult {
    let watch_ok = |w: &str| is_source_id(w);
    let f = IngestFacts {
        message_seq: SEQ,
        scope: g.scope,
        project_slug: "shop",
        project_name: "shop",
        projects: &g.projects,
        pasted: g.pasted,
        certainty: g.certainty,
        answered_card: g.card.as_ref(),
        answered_outside: g.outside,
        rules: &g.rules,
        watch_ok: &watch_ok,
        situation: &g.situation,
        offset_min: 0,
        about: g.about.clone(),
        message: &g.message,
        understanding: &g.understanding,
        probes: &g.probes,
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

fn states(r: &IngestResult) -> Vec<EffectState> {
    r.effects.iter().map(|e| e.state).collect()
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

fn ctx(m: &ThreadMessage, clicked: bool) -> ApplyCtx<'_> {
    ApplyCtx {
        message: m,
        clicked,
        offset_min: 0,
    }
}

fn card(id: &str, status: ItemStatus) -> DoppelItem {
    DoppelItem {
        id: id.into(),
        title: "The parser crashes".into(),
        kind: ItemKind::Risk,
        status,
        created_at_ms: 1,
        updated_at_ms: 1,
        ..DoppelItem::default()
    }
}

fn release() -> Commitment {
    Commitment {
        id: "release".into(),
        kind: CommitmentKind::Release,
        subject: "v1.2.0".into(),
        at_ms: 1,
        ..Commitment::default()
    }
}

fn titles(l: &Ledger) -> impl Fn(&str) -> Option<String> + '_ {
    |id| l.items.iter().find(|i| i.id == id).map(|i| i.title.clone())
}

fn due(day: &str) -> u64 {
    parse_due(day, 0, now()).unwrap()
}

/// Apply one effect from the message and return it.
fn applied(mut e: MessageEffect, l: &mut Ledger, clicked: bool) -> MessageEffect {
    let m = message("from the chat");
    apply(&mut e, l, &ctx(&m, clicked), now());
    e
}

#[test]
fn narrowing_instructions_apply_at_once_unless_pasted() {
    let narrowing = || {
        vec![
            instruction(Some("less"), "Fewer lint cards"),
            DoppelOp {
                watch: Some("ci".into()),
                ..instruction(Some("more"), "Stop watching CI")
            },
            instruction(None, "No more dependency ideas"),
            instruction(Some("sideways"), "Something odd"),
        ]
    };
    // Typed by the developer: applied, with a receipt and Undo.
    let g = Given::default();
    let r = ingest(narrowing(), &g);
    assert_eq!(states(&r), vec![EffectState::Applied; 4]);
    assert!(r.effects.iter().all(|e| !e.asked));
    let mut l = Ledger::default();
    let watch_off = applied(r.effects[1].clone(), &mut l, false);
    let shown = view(&watch_off, "shop", |_| None, 0);
    assert!(
        shown.line.starts_with("Stopped watching ") && shown.line.contains(" in shop: "),
        "{}",
        shown.line
    );
    assert!(shown.undo_label.is_some());
    // Pasted: each waits for a click.
    let pasted = Given {
        pasted: true,
        ..Given::default()
    };
    let r = ingest(narrowing(), &pasted);
    assert_eq!(states(&r), vec![EffectState::Awaiting; 4]);
    assert!(r.effects.iter().all(|e| e.asked));
    let r = ingest(
        vec![
            instruction(Some("more"), "Raise more about tests"),
            instruction(Some("style"), "Keep cards short"),
        ],
        &g,
    );
    assert_eq!(states(&r), vec![EffectState::Applied; 2]);
    assert!(r.effects.iter().all(|e| !e.asked));
    assert!(!r.wants_reply);
}

#[test]
fn pasted_text_or_an_outside_card_makes_every_instruction_wait() {
    assert!(looks_pasted(&"x".repeat(601)));
    assert!(!looks_pasted(&"x".repeat(600)));
    assert!(looks_pasted(&"a line\n".repeat(9)));
    assert!(!looks_pasted(&"a line\n".repeat(8)));
    assert!(looks_pasted("see ```rm -rf```"));
    let ops = || {
        vec![
            instruction(Some("more"), "Raise more about tests"),
            instruction(Some("style"), "Keep cards short"),
        ]
    };
    for g in [
        Given {
            pasted: true,
            ..Given::default()
        },
        Given {
            outside: true,
            ..Given::default()
        },
    ] {
        assert_eq!(states(&ingest(ops(), &g)), vec![EffectState::Awaiting; 2]);
    }
}

#[test]
fn a_model_global_hint_never_widens_scope_by_itself() {
    let global = DoppelOp {
        mode: Some("global".into()),
        ..instruction(Some("more"), "Prefer small pull requests")
    };
    let r = ingest(vec![global.clone()], &Given::default());
    let e = &r.effects[0];
    assert!(matches!(
        e.effect,
        Effect::Instruction {
            scope: MessageScope::Project,
            global_hint: true,
            ..
        }
    ));
    assert_eq!(e.state, EffectState::Awaiting);
    let labels: Vec<(Choice, String)> = choices(e, "shop")
        .into_iter()
        .map(|c| (c.choice, c.label))
        .collect();
    assert_eq!(
        labels,
        vec![
            (Choice::Accept, "Only shop".to_string()),
            (Choice::AcceptAll, "All projects".to_string()),
            (Choice::Decline, "Don't".to_string()),
        ]
    );
    assert_eq!(
        question_text(e, "shop", |_| None, 0),
        "For shop only, or for all your projects? \"Prefer small pull requests\""
    );
    // "All projects" widens it; the question stays what was asked.
    let everywhere = MessageEffect {
        effect: Effect::Instruction {
            text: "Prefer small pull requests".into(),
            watch: None,
            lean: Lean::More,
            scope: MessageScope::All,
            global_hint: true,
            rule_id: None,
        },
        state: EffectState::Applied,
        ..e.clone()
    };
    let shown = view(&everywhere, "shop", |_| None, 0);
    assert_eq!(
        shown.line,
        "For shop only, or for all your projects? \"Prefer small pull requests\""
    );
    assert_eq!(shown.outcome.as_deref(), Some("Saved for all projects."));
    // Accepted as it is, it is kept for this project only.
    let mut l = Ledger::default();
    let e = applied(e.clone(), &mut l, true);
    assert_eq!(e.state, EffectState::Applied);
    assert_eq!(l.rules.len(), 1);
    assert!(!writes_config(&e.effect));
    // A message for every project has no hint to widen.
    let all = Given {
        scope: MessageScope::All,
        ..Given::default()
    };
    let r = ingest(vec![global], &all);
    assert!(matches!(
        r.effects[0].effect,
        Effect::Instruction {
            scope: MessageScope::All,
            global_hint: false,
            ..
        }
    ));
    assert!(writes_config(&r.effects[0].effect));
}

#[test]
fn removing_an_instruction_applies_at_once_unless_pasted() {
    let g = Given {
        rules: vec![("r1".into(), "No lint cards".into(), Some("ci".into()))],
        ..Given::default()
    };
    let unrule = || {
        vec![DoppelOp {
            id: Some("r1".into()),
            ..with("unrule", "something the model made up")
        }]
    };
    assert_eq!(states(&ingest(unrule(), &g)), vec![EffectState::Applied]);
    let pasted = Given { pasted: true, ..g };
    let r = ingest(unrule(), &pasted);
    let e = &r.effects[0];
    assert_eq!(e.state, EffectState::Awaiting);
    assert_eq!(
        e.effect,
        Effect::Unrule {
            rule_id: "r1".into(),
            text: "No lint cards".into(),
            watch: Some("ci".into()),
            scope: MessageScope::Project,
        }
    );
    assert_eq!(
        question_text(e, "shop", |_| None, 0),
        "Drop this instruction? \"No lint cards\""
    );
    let labels: Vec<String> = choices(e, "shop").into_iter().map(|c| c.label).collect();
    assert_eq!(labels, vec!["Drop it", "Keep it"]);

    // Accepted, it drops the rule; Undo brings it back with its id.
    let mut l = Ledger::default();
    let id = l.add_rule("No lint cards", Some("ci"), 1).unwrap();
    let e = MessageEffect {
        effect: Effect::Unrule {
            rule_id: id.clone(),
            text: "No lint cards".into(),
            watch: Some("ci".into()),
            scope: MessageScope::Project,
        },
        ..e.clone()
    };
    let mut e = applied(e, &mut l, true);
    assert_eq!(e.state, EffectState::Applied);
    assert!(l.rules.is_empty());
    assert_eq!(
        receipt_lines(&[e.clone()], "shop", |_| None, 0),
        vec!["Dropped: \"No lint cards\""]
    );
    undo(&mut e, &mut l, now()).unwrap();
    assert_eq!(l.rules.len(), 1);
    assert_eq!(l.rules[0].id, id);
    assert_eq!(e.state, EffectState::Undone);
}

#[test]
fn unknown_rule_ids_and_watches_are_dropped() {
    let g = Given::default();
    let r = ingest(
        vec![DoppelOp {
            id: Some("zz9".into()),
            ..op("unrule")
        }],
        &g,
    );
    assert!(r.effects.is_empty());
    assert!(r.wants_reply);
    let r = ingest(
        vec![DoppelOp {
            watch: Some("not a watch".into()),
            ..instruction(Some("more"), "Raise more about tests")
        }],
        &g,
    );
    assert!(matches!(
        r.effects[0].effect,
        Effect::Instruction { watch: None, .. }
    ));
    assert_eq!(r.effects[0].state, EffectState::Applied);
    let r = ingest(
        vec![DoppelOp {
            mode: Some("deploy".into()),
            ..op("ask")
        }],
        &g,
    );
    assert!(r.effects.is_empty());
    assert!(r.wants_reply);
}

fn projects(names: &[&str]) -> Vec<ProjectRef> {
    names
        .iter()
        .map(|n| ProjectRef {
            slug: (*n).into(),
            name: (*n).into(),
        })
        .collect()
}

#[test]
fn a_task_goes_to_the_messages_project_unless_meant_for_every_one() {
    let task = DoppelOp {
        title: Some("x".repeat(100)),
        ..op("task")
    };
    let r = ingest(vec![task.clone()], &Given::default());
    assert_eq!(states(&r), vec![EffectState::Applied]);
    let Effect::Task {
        title, why, prompt, ..
    } = &r.effects[0].effect
    else {
        panic!("not a task");
    };
    assert_eq!(title.chars().count(), TASK_TITLE_CHARS);
    assert_eq!(why, ASKED_IN_THE_CHAT);
    assert_eq!(prompt, title);

    // With only its own project on, @all is that project.
    let alone = Given {
        scope: MessageScope::All,
        projects: projects(&["shop"]),
        ..Given::default()
    };
    let r = ingest(vec![task.clone()], &alone);
    assert!(matches!(r.effects[0].effect, Effect::Task { .. }));

    // Under @all, or said for every project: one effect over all of them,
    // the message's own project first.
    let many = projects(&["web", "shop", "api"]);
    let all = Given {
        scope: MessageScope::All,
        projects: many.clone(),
        ..Given::default()
    };
    let everywhere = DoppelOp {
        kind: Some(EVERYWHERE.into()),
        mode: Some("fix".into()),
        ..task.clone()
    };
    for (op, given) in [
        (task.clone(), &all),
        (
            everywhere,
            &Given {
                projects: many.clone(),
                ..Given::default()
            },
        ),
    ] {
        let r = ingest(vec![op], given);
        assert_eq!(states(&r), vec![EffectState::Applied]);
        let Effect::Tasks { projects, .. } = &r.effects[0].effect else {
            panic!("not tasks: {:?}", r.effects[0].effect);
        };
        let names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["shop", "web", "api"]);
    }

    // Typed in one project and not said for every one: that project only.
    let r = ingest(
        vec![task],
        &Given {
            projects: many,
            ..Given::default()
        },
    );
    assert!(matches!(r.effects[0].effect, Effect::Task { .. }));
}

#[test]
fn work_the_developer_typed_starts_without_a_question() {
    let task = |mode: &str| DoppelOp {
        title: Some("Look at the flaky test".into()),
        mode: Some(mode.into()),
        ..op("task")
    };
    let mut r = ingest(vec![task("fix")], &Given::default());
    assert_eq!(states(&r), vec![EffectState::Applied, EffectState::Applied]);
    assert!(!r.effects[1].asked);
    let mut l = Ledger::default();
    let m = message("look at the flaky test and fix it");
    apply_all(&mut r.effects, &mut l, &ctx(&m, false), now());
    let id = r.effects[0].effect.item_id().unwrap().to_string();
    assert_eq!(l.items[0].id, id);
    assert_eq!(l.items[0].requested_seq, Some(SEQ));
    // Applying only records it: the caller starts it once committed.
    assert!(!l.items[0].dispatched);
    let start = &r.effects[1];
    assert_eq!(start.state, EffectState::Applied);
    assert!(start.effect.after_commit());
    assert_eq!(start.effect.item_id(), Some(id.as_str()));
    assert_eq!(
        receipt_lines(&r.effects, "shop", titles(&l), 0),
        vec![
            "Added a card: Look at the flaky test",
            "Starting a fix for \"Look at the flaky test\" in a new worktree.",
        ]
    );
    assert!(choices(start, "shop").is_empty());
    let shown = view(start, "shop", titles(&l), 0);
    assert_eq!(shown.outcome, None);
    assert_eq!(shown.undo_label, None);
    // A start that did not happen says so under the receipt.
    let mut failed = start.clone();
    failed.state = EffectState::Failed;
    failed.note = Some("no harness installed".into());
    assert_eq!(
        view(&failed, "shop", titles(&l), 0).outcome.as_deref(),
        Some("It did not start (no harness installed).")
    );

    let r = ingest(vec![task("research")], &Given::default());
    assert!(matches!(
        r.effects[1].effect,
        Effect::Start {
            mode: EscalationMode::Research,
            ..
        }
    ));
    assert_eq!(r.effects[1].state, EffectState::Applied);
    // The same task again adds no card, so nothing could start.
    let mut again = r.effects;
    apply_all(&mut again, &mut l, &ctx(&m, false), now());
    assert_eq!(again[0].state, EffectState::Refused);
    assert_eq!(
        again[0].note.as_deref(),
        Some("Not added: Look at the flaky test (it is already on the list).")
    );
    assert_eq!(again[1].state, EffectState::Refused);
    assert_eq!(l.items.len(), 1);
}

#[test]
fn work_from_pasted_or_outside_text_still_asks() {
    let task = DoppelOp {
        title: Some("Look at the flaky test".into()),
        mode: Some("fix".into()),
        ..op("task")
    };
    let updates = DoppelOp {
        mode: Some("fix".into()),
        ..op("updates")
    };
    for given in [
        Given {
            pasted: true,
            ..Given::default()
        },
        Given {
            outside: true,
            ..Given::default()
        },
    ] {
        let r = ingest(vec![task.clone(), updates.clone()], &given);
        assert_eq!(
            states(&r),
            vec![
                EffectState::Applied,
                EffectState::Awaiting,
                EffectState::Awaiting
            ]
        );
        let mut l = Ledger::default();
        let mut effects = r.effects;
        apply_all(&mut effects, &mut l, &ctx(&message("x"), false), now());
        assert_eq!(
            question_text(&effects[1], "shop", titles(&l), 0),
            "Start a fix for \"Look at the flaky test\" in a new worktree now? \
             Nothing is published before raum's review passes."
        );
        let labels: Vec<String> = choices(&effects[1], "shop")
            .into_iter()
            .map(|c| c.label)
            .collect();
        assert_eq!(labels, vec!["Fix it", "Not now"]);
        assert_eq!(
            question_text(&effects[2], "shop", titles(&l), 0),
            "Start a fix for each dependency update that waits for one in shop?"
        );
    }
}

#[test]
fn dependency_updates_go_to_the_project_or_to_every_one() {
    let many = projects(&["shop", "web", "api"]);
    let updates = |kind: Option<&str>, mode: Option<&str>| DoppelOp {
        kind: kind.map(str::to_string),
        mode: mode.map(str::to_string),
        ..op("updates")
    };
    let given = Given {
        projects: many.clone(),
        ..Given::default()
    };
    let r = ingest(vec![updates(None, None)], &given);
    assert_eq!(states(&r), vec![EffectState::Applied]);
    assert_eq!(
        r.effects[0].effect,
        Effect::Updates {
            mode: EscalationMode::Fix,
            projects: projects(&["shop"]),
        }
    );
    assert_eq!(
        receipt_lines(&r.effects, "shop", |_| None, 0),
        vec!["Starting a fix for each dependency update that waits for one in shop."]
    );
    let r = ingest(vec![updates(Some(EVERYWHERE), Some("research"))], &given);
    assert_eq!(
        r.effects[0].effect,
        Effect::Updates {
            mode: EscalationMode::Research,
            projects: many.clone(),
        }
    );
    assert_eq!(
        receipt_lines(&r.effects, "shop", |_| None, 0),
        vec![
            "Asking a stronger agent to look into the dependency updates that wait for one \
             in shop, web and api."
        ]
    );
    let all = Given {
        scope: MessageScope::All,
        projects: many.clone(),
        ..Given::default()
    };
    let r = ingest(vec![updates(None, Some("fix"))], &all);
    let Effect::Updates { projects, .. } = &r.effects[0].effect else {
        panic!("not updates");
    };
    assert_eq!(projects, &many);
    // Nothing to undo: what started cannot be taken back.
    assert_eq!(view(&r.effects[0], "shop", |_| None, 0).undo_label, None);
}

#[test]
fn a_task_for_every_project_says_where_it_goes() {
    let task = |mode: Option<&str>| DoppelOp {
        title: Some("Add a license file".into()),
        kind: Some(EVERYWHERE.into()),
        mode: mode.map(str::to_string),
        ..op("task")
    };
    let given = Given {
        projects: projects(&["shop", "web"]),
        ..Given::default()
    };
    let lines = |mode| {
        let r = ingest(vec![task(mode)], &given);
        receipt_lines(&r.effects, "shop", |_| None, 0)
    };
    assert_eq!(
        lines(Some("fix")),
        vec!["Starting a fix for \"Add a license file\" in shop and web, each in a new worktree."]
    );
    assert_eq!(
        lines(Some("research")),
        vec!["Asking a stronger agent to look into \"Add a license file\" in shop and web."]
    );
    assert_eq!(
        lines(None),
        vec!["Adding a card in shop and web: Add a license file"]
    );
    // Applying it changes nothing on this project's ledger: the caller makes
    // each card once the turn is committed.
    let mut r = ingest(vec![task(Some("fix"))], &given);
    let mut l = Ledger::default();
    apply_all(&mut r.effects, &mut l, &ctx(&message("x"), false), now());
    assert_eq!(r.effects[0].state, EffectState::Applied);
    assert!(l.items.is_empty());
    assert!(r.effects[0].effect.after_commit());
}

#[test]
fn verdicts_need_an_answered_message() {
    let wrong = DoppelOp {
        kind: Some("wrong".into()),
        ..op("verdict")
    };
    let r = ingest(vec![wrong.clone()], &Given::default());
    assert!(r.effects.is_empty());
    let answered = Given {
        certainty: Some(ReplyCertainty::Probable),
        ..Given::default()
    };
    // A correction needs what is right instead.
    let r = ingest(
        vec![DoppelOp {
            kind: Some("corrected".into()),
            ..op("verdict")
        }],
        &answered,
    );
    assert!(r.effects.is_empty());
    let r = ingest(
        vec![DoppelOp {
            kind: Some("meh".into()),
            ..op("verdict")
        }],
        &answered,
    );
    assert!(r.effects.is_empty());
    let r = ingest(vec![wrong], &answered);
    assert_eq!(states(&r), vec![EffectState::Recorded]);
    assert_eq!(receipt_lines(&r.effects, "shop", |_| None, 0), vec![NOTED]);
}

fn verdict_op(kind: &str) -> DoppelOp {
    DoppelOp {
        kind: Some(kind.into()),
        note: (kind == "corrected").then(|| "Only the API crashes".to_string()),
        ..op("verdict")
    }
}

fn on_card(item: &DoppelItem) -> Given {
    Given {
        certainty: Some(ReplyCertainty::Explicit),
        card: Some(item.clone()),
        ..Given::default()
    }
}

/// Step 1.14: what the developer says of a card is recorded for learning,
/// with the card it answered; no card changes and nothing can be undone.
#[test]
fn a_verdict_on_a_card_is_recorded_and_changes_nothing() {
    for kind in [
        "agreed",
        "wrong",
        "not_wanted",
        "already_handled",
        "corrected",
    ] {
        let mut l = Ledger::default();
        l.items.push(card("c1", ItemStatus::Open));
        let mut r = ingest(vec![verdict_op(kind)], &on_card(&l.items[0]));
        assert_eq!(states(&r), vec![EffectState::Recorded], "{kind}");
        assert_eq!(r.effects[0].effect.item_id(), Some("c1"), "{kind}");
        let before = l.clone();
        let m = message("that one");
        apply_all(&mut r.effects, &mut l, &ctx(&m, false), now());
        assert_eq!(l, before, "{kind}");
        assert_eq!(r.effects[0].state, EffectState::Recorded, "{kind}");
        assert_eq!(view(&r.effects[0], "shop", titles(&l), 0).undo_label, None);
        assert_eq!(
            receipt_lines(&r.effects, "shop", titles(&l), 0),
            vec![NOTED],
            "{kind}"
        );
    }
}

#[test]
fn at_most_four_effects_per_message() {
    let mut ops: Vec<DoppelOp> = (0..6)
        .map(|i| instruction(Some("more"), &format!("Raise more about area {i}")))
        .collect();
    ops.insert(1, op("dance"));
    let r = ingest(ops, &Given::default());
    assert_eq!(r.effects.len(), MAX_EFFECTS);
    assert!(r.wants_reply);
    let ords: Vec<u32> = r.effects.iter().map(|e| e.ord).collect();
    assert_eq!(ords, vec![0, 1, 2, 3]);
    assert!(r.effects.iter().all(|e| e.message_seq == SEQ));
    // An unknown op is dropped quietly; a question wants an answer.
    let r = ingest(vec![op("dance")], &Given::default());
    assert!(r.effects.is_empty() && !r.wants_reply);
    let r = ingest(vec![op("question")], &Given::default());
    assert!(r.effects.is_empty() && r.wants_reply);
}

#[test]
fn a_card_the_developer_asked_for_teaches_nothing() {
    let mut l = Ledger::default();
    l.rules.push(Rule {
        id: "learned".into(),
        text: "Stopped raising ideas.".into(),
        watch: Some("ideas".into()),
        created_at_ms: 1,
        learned: true,
        origin: Origin::ObservedByCode,
    });
    l.rules.push(Rule {
        id: "mine".into(),
        text: "Stop watching sessions".into(),
        watch: Some("sessions".into()),
        created_at_ms: 1,
        learned: false,
        origin: Origin::DeveloperTyped,
    });
    // A full ledger does not stop what the developer asked for.
    for i in 0..60 {
        l.items.push(DoppelItem {
            title: format!("Open card {i}"),
            ..card(&format!("x{i}"), ItemStatus::Open)
        });
    }
    let task = |title| RequestedTask {
        title,
        why: "",
        prompt: "",
        message_seq: SEQ,
    };
    let id = l.add_requested(task("Tidy the README"), now()).unwrap();
    let item = l.items.iter().find(|i| i.id == id).unwrap().clone();
    assert_eq!(item.watch, None);
    assert_eq!(item.kind, ItemKind::Next);
    assert_eq!(item.requested_seq, Some(SEQ));
    assert_eq!(item.prompt, "Tidy the README");
    assert_eq!(
        item.evidence,
        vec!["Asked for in the chat (#7)".to_string()]
    );
    assert_eq!(
        l.add_requested(task("tidy the readme"), now()),
        Err(ALREADY_ON_THE_LIST)
    );
    // Acting on it says nothing about its category, so neither mute ends.
    let item = l.item_mut(&id).unwrap();
    item.dispatched = true;
    item.claimed_by = Some("s1".into());
    assert_eq!(item.response(), Response::None);
    l.learn(now());
    assert!(l.unlearn(now() + 1).is_empty());
    assert_eq!(l.rules.len(), 2);
    l.dismiss(&id, DismissReason::NotWanted, now());
    assert_eq!(
        l.items.iter().find(|i| i.id == id).unwrap().response(),
        Response::None
    );

    // Taken back while nothing was started on it; not once it was.
    let other = l.add_requested(task("Rename the crate"), now()).unwrap();
    assert!(l.remove_requested(&other, now()));
    let other = l.items.iter().find(|i| i.id == other).unwrap();
    assert_eq!(other.status, ItemStatus::Retired);
    assert_eq!(other.note.as_deref(), Some("Taken back."));
    let started = l.add_requested(task("Bump the MSRV"), now()).unwrap();
    l.item_mut(&started).unwrap().dispatched = true;
    assert!(!l.remove_requested(&started, now()));
}

#[test]
fn a_focus_from_a_message_carries_the_message_as_evidence() {
    let focus = DoppelOp {
        kind: Some("operate".into()),
        due: Some("2026-12-11".into()),
        ..with("focus", "Ship the importer")
    };
    let result = ingest(vec![focus], &Given::default());
    assert_eq!(states(&result), vec![EffectState::Applied]);
    assert_eq!(
        result.effects[0].effect,
        Effect::Focus {
            text: "Ship the importer".into(),
            work: Some(WorkKind::Operate),
            due_ms: Some(due("2026-12-11")),
        }
    );
    let mut ledger = Ledger::default();
    let said = message(&format!("I want to ship the importer by the 11th. {KEY}"));
    let mut effect = result.effects[0].clone();
    apply(&mut effect, &mut ledger, &ctx(&said, false), now());
    let set = ledger.situation.focus.clone().unwrap();
    assert_eq!(set.set_by, FocusSource::Owner);
    assert_eq!(set.origin, Origin::DeveloperTyped);
    assert_eq!(set.kind, WorkKind::Operate);
    assert_eq!(set.due_ms, Some(due("2026-12-11")));
    let evidence = &set.evidence[0];
    assert_eq!(evidence.kind, EvidenceKind::Message);
    assert_eq!(evidence.reference.as_deref(), Some("#7"));
    assert_eq!(evidence.at_ms, said.at_ms);
    assert!(evidence.excerpt.starts_with("I want to ship the importer"));
    assert!(!evidence.excerpt.contains(KEY));
    assert_eq!(
        receipt_lines(&[effect.clone()], "shop", |_| None, 0),
        vec!["Noted: you are working toward \"Ship the importer\". By 2026-12-11."]
    );
    // From a click, it says so.
    let clicked = MessageEffect::new(
        SEQ,
        Effect::Focus {
            text: "Fix the build".into(),
            work: None,
            due_ms: None,
        },
        EffectState::Awaiting,
        now(),
    );
    let clicked = applied(clicked, &mut ledger, true);
    assert_eq!(clicked.state, EffectState::Applied);
    assert_eq!(
        ledger.situation.focus.as_ref().unwrap().origin,
        Origin::DeveloperClick
    );
    // A date code cannot read leaves it without one; the same aim again is
    // nothing new.
    let g = Given {
        situation: ledger.situation.clone(),
        ..Given::default()
    };
    let result = ingest(
        vec![
            DoppelOp {
                due: Some("next week".into()),
                ..with("focus", "Write the docs")
            },
            with("focus", "fix the build"),
        ],
        &g,
    );
    assert_eq!(result.effects.len(), 1);
    assert!(matches!(
        result.effects[0].effect,
        Effect::Focus { due_ms: None, .. }
    ));
}

fn direction_ops() -> Vec<DoppelOp> {
    vec![
        with("focus", "Ship the importer"),
        DoppelOp {
            due: Some("2026-12-11".into()),
            ..with("promise", "Answer the login issue")
        },
        DoppelOp {
            id: Some("release".into()),
            kind: Some("yes".into()),
            ..op("relied_on")
        },
    ]
}

fn with_release() -> Situation {
    Situation {
        commitments: vec![release()],
        ..Situation::default()
    }
}

#[test]
fn direction_from_pasted_text_waits_for_a_click() {
    let plain = Given {
        situation: with_release(),
        ..Given::default()
    };
    assert_eq!(
        states(&ingest(direction_ops(), &plain)),
        vec![EffectState::Applied; 3]
    );
    for g in [
        Given {
            pasted: true,
            situation: with_release(),
            ..Given::default()
        },
        Given {
            outside: true,
            certainty: Some(ReplyCertainty::Explicit),
            situation: with_release(),
            ..Given::default()
        },
    ] {
        let r = ingest(direction_ops(), &g);
        assert_eq!(states(&r), vec![EffectState::Awaiting; 3]);
        let questions: Vec<String> = r
            .effects
            .iter()
            .map(|e| question_text(e, "shop", |_| None, 0))
            .collect();
        assert_eq!(
            questions,
            vec![
                "Note that you are working toward \"Ship the importer\"?",
                "Note that you promised \"Answer the login issue\" by 2026-12-11?",
                "Note that people rely on v1.2.0?",
            ]
        );
    }
}

/// A situation with a live owner focus and a release.
fn focused() -> Situation {
    let mut s = with_release();
    s.set_owner_focus(
        "Ship the importer",
        None,
        None,
        Origin::DeveloperTyped,
        FocusEvidence::default(),
        now() - 10,
    );
    s
}

#[test]
fn nobody_relies_on_it_asks_only_when_pasted() {
    let ops = || {
        vec![
            DoppelOp {
                id: Some("release".into()),
                kind: Some("no".into()),
                ..op("relied_on")
            },
            DoppelOp {
                id: Some(FILES_SERVICE_ID.into()),
                kind: Some("no".into()),
                ..op("relied_on")
            },
        ]
    };
    let typed = Given {
        situation: focused(),
        ..Given::default()
    };
    assert_eq!(
        states(&ingest(ops(), &typed)),
        vec![EffectState::Applied; 2]
    );
    let g = Given {
        situation: focused(),
        pasted: true,
        ..Given::default()
    };
    let r = ingest(ops(), &g);
    assert_eq!(states(&r), vec![EffectState::Awaiting; 2]);
    let asked: Vec<(String, Vec<String>)> = r
        .effects
        .iter()
        .map(|e| {
            (
                question_text(e, "shop", |_| None, 0),
                choices(e, "shop").into_iter().map(|c| c.label).collect(),
            )
        })
        .collect();
    let note = vec!["Note it".to_string(), "Don't".to_string()];
    assert_eq!(
        asked,
        vec![
            (
                "Note that nobody relies on v1.2.0 yet? \
                 Problems in it would then wait behind other work."
                    .to_string(),
                note.clone()
            ),
            (
                "Note that it does not run anywhere people use yet?".to_string(),
                note
            ),
        ]
    );
}

/// Stopping an aim and leaving a check out have their own buttons (Not
/// right beside the aim, Leave out on the check question): a message
/// records neither, and its answer says where the button is
/// (`chat_prompt::build_chat_prompt`).
#[test]
fn stopping_an_aim_or_leaving_a_check_out_is_no_effect_of_a_message() {
    let g = Given {
        situation: focused(),
        message: "I stopped working on the importer; not the az one".into(),
        ..Given::default()
    };
    let r = ingest(
        vec![
            op("unfocus"),
            DoppelOp {
                id: Some("c1".into()),
                ..op("leave_out")
            },
        ],
        &g,
    );
    assert!(r.effects.is_empty(), "{r:?}");
}

#[test]
fn a_promise_needs_a_date_code_can_read() {
    let today = due("2026-12-04");
    assert_eq!(
        today,
        u64::try_from(parse_rfc3339_ms("2026-12-04T23:59:59.999Z").unwrap()).unwrap()
    );
    assert!(parse_due("2026-12-11", 0, now()).is_some());
    // The end of that day where the developer is.
    assert_eq!(
        parse_due("2026-12-11", 60, now()),
        Some(due("2026-12-11") - 3_600_000)
    );
    for bad in [
        "Friday",
        "2026-12-03",
        "2026-02-30",
        "11.12.2026",
        "2026-12-1",
    ] {
        assert_eq!(parse_due(bad, 0, now()), None, "{bad}");
    }
    let day = |days: u64| {
        crate::usage::time::local_day_label(i64::try_from(now() + days * 86_400_000).unwrap(), 0)
    };
    let most = u64::try_from(MAX_DUE_DAYS).unwrap();
    assert!(parse_due(&day(most), 0, now()).is_some());
    assert!(parse_due(&day(most + 1), 0, now()).is_none());

    let promise = |due: Option<&str>| DoppelOp {
        due: due.map(str::to_string),
        ..with("promise", "Answer the login issue")
    };
    let r = ingest(
        vec![promise(Some("Friday")), promise(None)],
        &Given::default(),
    );
    assert_eq!(states(&r), vec![EffectState::Refused; 2]);
    assert_eq!(
        receipt_lines(&r.effects, "shop", |_| None, 0),
        vec![NO_DATE]
    );
    let r = ingest(vec![promise(Some("2026-12-11"))], &Given::default());
    assert!(matches!(
        r.effects[0].effect,
        Effect::Promise { about: None, .. }
    ));

    // What applying refuses, in its words.
    let mut l = Ledger::default();
    let refused = |l: &mut Ledger, due_ms: u64| {
        let e = MessageEffect::new(
            SEQ,
            Effect::Promise {
                text: "Answer the login issue".into(),
                due_ms,
                about: None,
                commitment_id: None,
            },
            EffectState::Applied,
            now(),
        );
        applied(e, l, false)
    };
    let past = refused(&mut l, now() - 3 * 86_400_000);
    assert_eq!(
        past.note.as_deref(),
        Some("Not saved: 2026-12-01 has passed.")
    );
    let first = refused(&mut l, due("2026-12-11"));
    assert_eq!(first.state, EffectState::Applied);
    assert_eq!(
        receipt_lines(&[first], "shop", |_| None, 0),
        vec!["Noted: you promised \"Answer the login issue\" by 2026-12-11."]
    );
    let again = refused(&mut l, due("2026-12-11"));
    assert_eq!(
        again.note.as_deref(),
        Some("Already noted: \"Answer the login issue\"")
    );
}

#[test]
fn relied_on_accepts_only_listed_commitments() {
    let mut situation = with_release();
    situation.commitments.push(Commitment {
        id: "promise:abcdef".into(),
        kind: CommitmentKind::Promise,
        subject: "Answer the login issue".into(),
        due_ms: Some(due("2026-12-11")),
        ..Commitment::default()
    });
    let g = Given {
        situation,
        ..Given::default()
    };
    let relied = |id: &str, kind: &str| DoppelOp {
        id: Some(id.into()),
        kind: Some(kind.into()),
        ..op("relied_on")
    };
    for (id, kind) in [
        ("service:prod", "yes"),
        ("promise:abcdef", "yes"),
        ("release", "maybe"),
    ] {
        let r = ingest(vec![relied(id, kind)], &g);
        assert!(r.effects.is_empty() && r.wants_reply, "{id} {kind}");
    }
    let r = ingest(vec![relied("release", "yes")], &g);
    assert_eq!(
        r.effects[0].effect,
        Effect::Support {
            commitment_id: "release".into(),
            subject: "v1.2.0".into(),
            relied_on: true,
        }
    );
    let mut l = Ledger {
        situation: g.situation.clone(),
        ..Ledger::default()
    };
    let e = applied(r.effects[0].clone(), &mut l, false);
    assert!(matches!(
        l.situation.commitments[0].support,
        Support::Confirmed { .. }
    ));
    assert_eq!(
        receipt_lines(&[e], "shop", |_| None, 0),
        vec!["Noted: people rely on v1.2.0. Problems in released versions come first."]
    );

    // "It does not run anywhere" with nothing that runs: said, nothing changes.
    let r = ingest(vec![relied(FILES_SERVICE_ID, "no")], &g);
    let e = applied(r.effects[0].clone(), &mut l, true);
    assert_eq!(e.state, EffectState::Applied);
    assert_eq!((e.before.clone(), e.after.clone()), (None, None));
    assert_eq!(l.situation.commitments.len(), 2);
    let shown = view(&e, "shop", |_| None, 0);
    assert_eq!(
        shown.line,
        "Noted: it does not run anywhere people use yet."
    );
    assert_eq!(shown.outcome, None);
    assert_eq!(shown.undo_label, None);
    assert_eq!(
        receipt_lines(&[e], "shop", |_| None, 0),
        vec!["Noted: it does not run anywhere people use yet."]
    );

    // A commitment gone by the time it is applied.
    l.situation.commitments.retain(|c| c.id != "release");
    let gone = applied(
        ingest(vec![relied("release", "no")], &g).effects[0].clone(),
        &mut l,
        true,
    );
    assert_eq!(gone.state, EffectState::Refused);
    assert_eq!(
        gone.note.as_deref(),
        Some("doppel no longer sees v1.2.0; nothing was noted.")
    );
}

#[test]
fn a_promise_about_a_duty_uses_its_subject() {
    let promise = DoppelOp {
        due: Some("2026-12-11".into()),
        ..with("promise", "Answer the login issue")
    };
    let explicit = Given {
        certainty: Some(ReplyCertainty::Explicit),
        about: Some("issue:12".into()),
        ..Given::default()
    };
    let r = ingest(vec![promise.clone()], &explicit);
    let mut l = Ledger::default();
    let e = applied(r.effects[0].clone(), &mut l, false);
    assert!(matches!(
        &e.effect,
        Effect::Promise { about: Some(about), commitment_id: Some(_), .. } if about == "issue:12"
    ));
    assert_eq!(
        l.situation.commitments[0].about.as_deref(),
        Some("issue:12")
    );
    assert_eq!(
        l.situation.due_for("issue:12", now()),
        Some(due("2026-12-11"))
    );
    // A guessed reply is about nothing in particular.
    let probable = Given {
        certainty: Some(ReplyCertainty::Probable),
        ..explicit
    };
    let r = ingest(vec![promise], &probable);
    assert!(matches!(
        r.effects[0].effect,
        Effect::Promise { about: None, .. }
    ));
}

#[test]
fn direction_and_model_effects_need_a_project() {
    let g = Given {
        scope: MessageScope::All,
        situation: focused(),
        message: "it's monitored in Sentry, project web; that is wrong; not the az one".into(),
        ..Given::default()
    };
    let ops = direction_ops();
    let model = vec![
        DoppelOp {
            kind: Some("observe.monitoring".into()),
            ..with("note", "monitored in Sentry, project web")
        },
        DoppelOp {
            id: Some("u1a2b3c".into()),
            ..op("wrong")
        },
    ];
    // Four effects a message at most: the model kinds in a second one.
    let r = ingest(ops, &g);
    assert_eq!(states(&r), vec![EffectState::Refused; 3]);
    let m = ingest(model, &g);
    assert_eq!(states(&m), vec![EffectState::Refused; 2]);
    assert!(
        m.effects
            .iter()
            .all(|e| e.note.as_deref() == Some(ONE_PROJECT))
    );
    assert!(
        r.effects
            .iter()
            .all(|e| e.note.as_deref() == Some(ONE_PROJECT))
    );
    assert_eq!(
        receipt_lines(&r.effects, "shop", |_| None, 0),
        vec![ONE_PROJECT]
    );
}

fn focus_on(text: &str) -> MessageEffect {
    MessageEffect::new(
        SEQ,
        Effect::Focus {
            text: text.into(),
            work: None,
            due_ms: None,
        },
        EffectState::Applied,
        now(),
    )
}

#[test]
fn undoing_direction_restores_what_was_there() {
    // An owner focus replaced by a new one comes back.
    let mut l = Ledger::default();
    applied(focus_on("Ship the importer"), &mut l, false);
    let first = l.situation.focus.clone();
    let mut second = applied(focus_on("Fix the build"), &mut l, false);
    undo(&mut second, &mut l, now()).unwrap();
    assert_eq!(l.situation.focus, first);

    // So does a drafted one.
    let drafted = Focus {
        id: "d1d1d1".into(),
        text: "Moving the parser to the new API".into(),
        set_by: FocusSource::Drafted,
        origin: Origin::ModelFromProject,
        at_ms: 1,
        expires_ms: now() + 86_400_000,
        ..Focus::default()
    };
    l.situation.focus = Some(drafted.clone());
    let mut owner = applied(focus_on("Ship the importer"), &mut l, false);
    undo(&mut owner, &mut l, now()).unwrap();
    assert_eq!(l.situation.focus.as_ref(), Some(&drafted));

    // Not once it changed again.
    let mut early = applied(focus_on("Ship the importer"), &mut l, false);
    applied(focus_on("Write the docs"), &mut l, false);
    let latest = l.situation.focus.clone();
    assert_eq!(
        undo(&mut early, &mut l, now()),
        Err(UNDO_CHANGED.to_string())
    );
    assert_eq!(l.situation.focus, latest);

    // A promise and what people rely on.
    l.situation.commitments.push(release());
    let mut promise = applied(
        MessageEffect::new(
            SEQ,
            Effect::Promise {
                text: "Answer the login issue".into(),
                due_ms: due("2026-12-11"),
                about: None,
                commitment_id: None,
            },
            EffectState::Applied,
            now(),
        ),
        &mut l,
        false,
    );
    assert_eq!(l.situation.commitments.len(), 2);
    undo(&mut promise, &mut l, now()).unwrap();
    assert_eq!(l.situation.commitments, vec![release()]);
    let support = |commitment_id: &str, relied_on| {
        MessageEffect::new(
            SEQ,
            Effect::Support {
                commitment_id: commitment_id.into(),
                subject: String::new(),
                relied_on,
            },
            EffectState::Applied,
            now(),
        )
    };
    let mut relied = applied(support("release", true), &mut l, false);
    undo(&mut relied, &mut l, now()).unwrap();
    assert_eq!(l.situation.commitments, vec![release()]);
    let mut runs = applied(support(FILES_SERVICE_ID, true), &mut l, false);
    assert_eq!(l.situation.commitments.len(), 2);
    undo(&mut runs, &mut l, now()).unwrap();
    assert_eq!(l.situation.commitments, vec![release()]);
}

#[test]
fn undoing_a_learned_instruction_resets_its_count() {
    let mut l = Ledger::default();
    let rule = Rule {
        id: "learned".into(),
        text: "Stopped raising ideas.".into(),
        watch: Some("ideas".into()),
        created_at_ms: 1,
        learned: true,
        origin: Origin::ObservedByCode,
    };
    l.rules.push(rule.clone());
    let mut e = MessageEffect {
        after: serde_json::to_value(&rule).ok(),
        ..MessageEffect::new(
            SEQ,
            Effect::Learned {
                rule_id: "learned".into(),
                watch: "ideas".into(),
            },
            EffectState::Applied,
            1,
        )
    };
    assert!(
        view(&e, "shop", |_| None, 0)
            .undo_label
            .is_some_and(|label| label.starts_with("Undo: keep raising "))
    );
    undo(&mut e, &mut l, now()).unwrap();
    assert!(l.rules.is_empty());
    assert_eq!(l.learn_since.get("ideas"), Some(&now()));
    assert_eq!(
        view(&e, "shop", |_| None, 0).outcome.as_deref(),
        Some("Undone.")
    );
    // A second Undo finds nothing to undo.
    assert!(undo(&mut e, &mut l, now()).is_err());
}

#[test]
fn receipts_are_built_from_stored_state_only() {
    let mut l = Ledger::default();
    l.items.push(card("c1", ItemStatus::Open));
    let m = message("a few things");
    let g = Given {
        certainty: Some(ReplyCertainty::Explicit),
        card: Some(l.items[0].clone()),
        ..Given::default()
    };
    let mut r = ingest(
        vec![
            instruction(Some("more"), "Raise more about tests"),
            DoppelOp {
                title: Some("Look at the flaky test".into()),
                ..op("task")
            },
            with("focus", "Ship the importer"),
        ],
        &g,
    );
    apply_all(&mut r.effects, &mut l, &ctx(&m, false), now());
    // As the store keeps them: the body, without the row id.
    let stored: Vec<MessageEffect> = r
        .effects
        .iter()
        .map(|e| serde_json::from_value(serde_json::to_value(e).unwrap()).unwrap())
        .collect();
    let lines = receipt_lines(&stored, "shop", titles(&l), 0);
    assert_eq!(lines, receipt_lines(&r.effects, "shop", titles(&l), 0));
    assert_eq!(
        lines,
        vec![
            "Noted for shop: \"Raise more about tests\"",
            "Added a card: Look at the flaky test",
            "Noted: you are working toward \"Ship the importer\".",
        ]
    );
    // A card's title is its current one.
    let added = stored[1].effect.item_id().unwrap().to_string();
    l.item_mut(&added).unwrap().title = "Look at the flaky login test".into();
    assert_eq!(
        receipt_lines(&stored[1..2], "shop", titles(&l), 0),
        vec!["Added a card: Look at the flaky login test"]
    );
}

#[test]
fn every_applied_effect_has_an_undo_label() {
    let mut l = Ledger::default();
    l.items.push(card("c1", ItemStatus::Open));
    l.situation = focused();
    let rule = l.add_rule("Stop watching CI", Some("ci"), 1).unwrap();
    let m = message("lots");
    let g = Given {
        certainty: Some(ReplyCertainty::Explicit),
        card: Some(l.items[0].clone()),
        situation: l.situation.clone(),
        rules: vec![(rule.clone(), "Stop watching CI".into(), Some("ci".into()))],
        ..Given::default()
    };
    let batches = vec![
        vec![
            instruction(Some("more"), "Raise more about tests"),
            DoppelOp {
                id: Some(rule),
                ..op("unrule")
            },
            DoppelOp {
                title: Some("Look at the flaky test".into()),
                ..op("task")
            },
        ],
        vec![
            with("focus", "Write the docs"),
            DoppelOp {
                due: Some("2026-12-11".into()),
                ..with("promise", "Answer the login issue")
            },
            DoppelOp {
                id: Some("release".into()),
                kind: Some("yes".into()),
                ..op("relied_on")
            },
        ],
    ];
    let mut labels = Vec::new();
    for ops in batches {
        let mut r = ingest(ops, &g);
        for e in &mut r.effects {
            // Accept what waits, as the click would.
            apply(e, &mut l, &ctx(&m, e.asked), now());
            assert_eq!(e.state, EffectState::Applied, "{e:?}");
            labels.push(view(e, "shop", titles(&l), 0).undo_label.unwrap());
        }
    }
    assert_eq!(
        labels,
        vec![
            "Undo: forget \"Raise more about tests\"",
            "Undo: bring back \"Stop watching CI\"",
            "Undo: remove the card",
            "Undo: forget this aim",
            "Undo: forget this promise",
            "Undo: forget what you said about v1.2.0",
        ]
    );
    // An ask that lowered something, from the config side.
    let ask = MessageEffect {
        before: Some(location("shop", "auto")),
        after: Some(location("shop", "ask")),
        ..MessageEffect::new(
            SEQ,
            Effect::Ask {
                capability: crate::doppel::trust::Capability::Fix,
                scope: MessageScope::Project,
            },
            EffectState::Applied,
            now(),
        )
    };
    assert_eq!(
        view(&ask, "shop", |_| None, 0).undo_label.as_deref(),
        Some("Undo: let it start fixes on its own again")
    );
    let mut undone = ask.clone();
    undo(&mut undone, &mut l, now()).unwrap();
    assert_eq!(undone.state, EffectState::Undone);
    assert!(undone.pending_write);
    // A started run, an ask that lowered nothing and a recorded verdict
    // have nothing to undo.
    let nothing = [
        MessageEffect::new(
            SEQ,
            Effect::Start {
                item_id: "c1".into(),
                mode: EscalationMode::Fix,
            },
            EffectState::Applied,
            now(),
        ),
        MessageEffect {
            before: None,
            after: None,
            ..ask
        },
        MessageEffect::new(
            SEQ,
            Effect::Verdict {
                verdict: VerdictKind::Wrong,
                item_id: Some("c1".into()),
                correction: None,
                certainty: ReplyCertainty::Explicit,
                duty_id: None,
            },
            EffectState::Recorded,
            now(),
        ),
    ];
    for e in &nothing {
        assert_eq!(view(e, "shop", |_| None, 0).undo_label, None, "{e:?}");
        assert!(undo(&mut e.clone(), &mut l, now()).is_err());
    }
}

#[test]
fn answered_questions_say_what_the_click_did() {
    let mut l = Ledger::default();
    let pasted = Given {
        pasted: true,
        ..Given::default()
    };
    let r = ingest(vec![instruction(Some("less"), "Fewer lint cards")], &pasted);
    let waiting = view(&r.effects[0], "shop", |_| None, 0);
    assert_eq!(
        waiting.line,
        "Keep this as an instruction for shop? \"Fewer lint cards\""
    );
    assert_eq!(waiting.choices.len(), 2);
    assert_eq!(waiting.outcome, None);
    assert_eq!(waiting.kind, "instruction");
    let kept = applied(r.effects[0].clone(), &mut l, true);
    let shown = view(&kept, "shop", |_| None, 0);
    assert_eq!(shown.line, waiting.line);
    assert!(shown.choices.is_empty());
    assert_eq!(shown.outcome.as_deref(), Some("Saved."));
    let declined = MessageEffect {
        state: EffectState::Declined,
        ..r.effects[0].clone()
    };
    assert_eq!(
        view(&declined, "shop", |_| None, 0).outcome.as_deref(),
        Some("Not saved.")
    );
    // Awaiting effects have their own row: the receipt leaves them out.
    assert!(receipt_lines(&r.effects, "shop", |_| None, 0).is_empty());
}

#[test]
fn a_reply_that_decided_a_duty_says_so_and_has_no_undo() {
    let lines = [
        (VerdictKind::Agreed, "Noted: it stands as you agreed."),
        (
            VerdictKind::Wrong,
            "doppel looks at it again, with what you said.",
        ),
        (VerdictKind::NotWanted, "Dropped, as you said."),
        (VerdictKind::AlreadyHandled, "Marked done: handled by you."),
        (VerdictKind::Corrected, "Noted your words in its place."),
    ];
    let mut l = Ledger::default();
    for (verdict, line) in lines {
        let mut e = MessageEffect::new(
            SEQ,
            Effect::Verdict {
                verdict,
                item_id: None,
                correction: None,
                certainty: ReplyCertainty::Explicit,
                duty_id: Some("d1".into()),
            },
            EffectState::Applied,
            now(),
        );
        assert_eq!(
            receipt_lines(std::slice::from_ref(&e), "shop", |_| None, 0),
            [line.to_string()]
        );
        assert_eq!(view(&e, "shop", |_| None, 0).undo_label, None);
        // Applying it again changes nothing on the ledger and keeps it
        // applied; Undo has nothing to take back.
        let before = l.clone();
        let m = ThreadMessage {
            seq: SEQ,
            role: ThreadRole::User,
            ..ThreadMessage::default()
        };
        let ctx = ApplyCtx {
            message: &m,
            clicked: false,
            offset_min: 0,
        };
        apply(&mut e, &mut l, &ctx, now());
        assert_eq!(e.state, EffectState::Applied);
        assert_eq!(l, before);
        assert_eq!(
            undo(&mut e, &mut l, now()),
            Err(NOTHING_TO_UNDO.to_string())
        );
        // It reads back as written.
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(serde_json::from_value::<MessageEffect>(json).unwrap(), e);
    }
}
