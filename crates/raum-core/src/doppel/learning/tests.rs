use super::*;
use crate::doppel::ItemKind;

#[test]
fn a_click_on_a_card_carries_its_title_and_category() {
    let mut ledger = Ledger::default();
    ledger.items.push(DoppelItem {
        id: "c1".into(),
        title: "CI is red on main".into(),
        watch: Some("ci".into()),
        kind: ItemKind::Gap,
        ..DoppelItem::default()
    });
    let e = click_on_card(&ledger, "c1", "dismiss", 7);
    assert_eq!(e.kind, EpisodeKind::Click);
    assert_eq!(e.actor, Actor::Developer);
    assert_eq!(e.subject.as_deref(), Some("c1"));
    assert_eq!(e.category.as_deref(), Some("ci"));
    assert_eq!(e.text, "CI is red on main");
    assert_eq!(e.verdict.as_deref(), Some("dismiss"));
    // A card that is gone is still recorded by its id.
    let gone = act_on_card(&ledger, "zz", Actor::Agent, "claim", Some("s1"), 8);
    assert_eq!(gone.kind, EpisodeKind::Act);
    assert_eq!(gone.subject.as_deref(), Some("zz"));
    assert_eq!(gone.session.as_deref(), Some("s1"));
    assert!(gone.text.is_empty() && gone.category.is_none());
}

#[test]
fn cited_ids_read_and_write_as_the_prompt_shows_them() {
    use crate::doppel::Cited;
    for (text, cited) in [
        ("P12", Cited::Prompt(12)),
        ("S3", Cited::Said(3)),
        ("E40", Cited::Episode(40)),
    ] {
        assert_eq!(text.parse::<Cited>().unwrap(), cited);
        assert_eq!(cited.to_string(), text);
        let json = serde_json::to_string(&cited).unwrap();
        assert_eq!(json, format!("\"{text}\""));
        assert_eq!(serde_json::from_str::<Cited>(&json).unwrap(), cited);
    }
    assert_eq!(" e7 ".parse::<Cited>().unwrap(), Cited::Episode(7));
    for bad in ["", "P", "X1", "P-1", "P1a", "L3", "C1f2e3a", "E 4"] {
        assert!(bad.parse::<Cited>().is_err(), "{bad}");
    }
    assert!(serde_json::from_str::<Cited>("\"Q1\"").is_err());
}

// Lesson rules (L2).

use crate::doppel::ledger::LedgerLimits;
use crate::doppel::model::{JournalKind, Response};

const NOW: u64 = 1_796_000_000_000;
const KEY: &str = "sk-ant-api03-abcdefghijklmnop1234";

fn typed(seq: u64, session: &str, day: u64) -> JournalEntry {
    JournalEntry {
        seq,
        at_ms: NOW + day * DAY_MS,
        kind: JournalKind::Prompt,
        session: session.into(),
        text: format!("prompt {seq}"),
        author: Some(PromptAuthor::Typed),
        ..JournalEntry::default()
    }
}

fn said(seq: u64, day: u64) -> ThreadMessage {
    ThreadMessage {
        seq,
        at_ms: NOW + day * DAY_MS,
        role: ThreadRole::User,
        text: format!("message {seq}"),
        ..ThreadMessage::default()
    }
}

fn clicked(id: i64, day: u64) -> Episode {
    Episode {
        id,
        at_ms: NOW + day * DAY_MS,
        kind: EpisodeKind::Click,
        actor: Actor::Developer,
        verdict: Some("dismiss".into()),
        ..Episode::default()
    }
}

/// P1 (s1, day 0), P2 (s1, day 0), P3 (s2, day 0), P7 (s1, day 1),
/// P8 (s1, day 2), P9 (s3, day 3); S4 (day 1); E5 (day 0), E6 (day 2) clicks.
fn shown() -> Shown {
    Shown {
        prompts: vec![
            typed(1, "s1", 0),
            typed(2, "s1", 0),
            typed(3, "s2", 0),
            typed(7, "s1", 1),
            typed(8, "s1", 2),
            typed(9, "s3", 3),
        ],
        said: vec![said(4, 1)],
        episodes: vec![clicked(5, 0), clicked(6, 2)],
    }
}

fn op(op: &str, id: Option<&str>, note: &str, kind: &str, evidence: &[&str]) -> DoppelOp {
    DoppelOp {
        op: op.into(),
        id: id.map(str::to_string),
        note: (!note.is_empty()).then(|| note.to_string()),
        kind: (!kind.is_empty()).then(|| kind.to_string()),
        mode: Some("project".into()),
        evidence: Some(evidence.iter().map(|e| (*e).to_string()).collect()),
        ..DoppelOp::default()
    }
}

fn lesson(note: &str, kind: &str, evidence: &[&str]) -> DoppelOp {
    op("lesson", None, note, kind, evidence)
}

fn run(ledger: &mut Ledger, ops: Vec<DoppelOp>) -> LearningReport {
    apply_learning_ops(
        ledger,
        &DoppelOps {
            ops,
            ..DoppelOps::default()
        },
        &shown(),
        NOW + 10 * DAY_MS,
    )
}

fn only(ledger: &Ledger, text: &str) -> Lesson {
    ledger
        .lessons
        .iter()
        .find(|l| l.text == text)
        .unwrap_or_else(|| panic!("no lesson {text:?} in {:?}", ledger.lessons))
        .clone()
}

#[test]
fn a_habit_needs_two_typed_prompts_or_messages_from_different_sessions_or_days() {
    let mut l = Ledger::default();
    let r = run(
        &mut l,
        vec![
            // Twice in one session on one day is one occasion.
            lesson("Run the tests first", "habit", &["P1", "P2"]),
            // Once is no lesson.
            lesson("Use pnpm", "habit", &["P1"]),
            // A click says nothing about how they want work done.
            lesson("Keep the old parser", "habit", &["P1", "E6"]),
        ],
    );
    assert_eq!(r.rejected, 3);
    assert!(l.lessons.is_empty());
    let r = run(
        &mut l,
        vec![
            // Two sessions on one day, or one session and a message on
            // another day.
            lesson("Run the tests first", "habit", &["P1", "P3"]),
            lesson("Answer in German", "habit", &["P2", "S4"]),
        ],
    );
    assert_eq!(r.rejected, 0, "{:?}", r.outcomes);
    for text in ["Run the tests first", "Answer in German"] {
        let lesson = only(&l, text);
        assert_eq!(lesson.state, LessonState::Candidate);
        assert_eq!(lesson.origin, Origin::DeveloperTyped);
        assert!(!lesson.delivery_only);
        assert_eq!(lesson.scope, LessonScope::Project);
        assert_eq!(lesson.history.len(), 1);
    }
    assert_eq!(
        only(&l, "Answer in German").evidence,
        [Cited::Prompt(2), Cited::Said(4)]
    );
    // A kind, a scope and a sentence are needed.
    let mut no_mode = lesson("Squash merges", "habit", &["P7", "P9"]);
    no_mode.mode = None;
    let r = run(
        &mut l,
        vec![
            no_mode,
            lesson("Squash merges", "chore", &["P7", "P9"]),
            lesson("", "habit", &["P7", "P9"]),
        ],
    );
    assert_eq!(r.rejected, 3);
    // Developer scope is kept as such.
    let mut anywhere = lesson("Prefers small commits", "habit", &["P7", "P9"]);
    anywhere.mode = Some("developer".into());
    run(&mut l, vec![anywhere]);
    assert_eq!(
        only(&l, "Prefers small commits").scope,
        LessonScope::Developer
    );
}

#[test]
fn click_only_lessons_are_delivery_only() {
    let mut l = Ledger::default();
    let r = run(
        &mut l,
        vec![
            lesson("Acts on CI failures", "values", &["E5", "E6"]),
            lesson("Turns down refactor ideas", "avoids", &["P1", "E6"]),
        ],
    );
    assert_eq!(r.rejected, 0, "{:?}", r.outcomes);
    let clicks = only(&l, "Acts on CI failures");
    assert!(clicks.delivery_only);
    assert_eq!(clicks.origin, Origin::DeveloperClick);
    let mixed = only(&l, "Turns down refactor ideas");
    assert!(!mixed.delivery_only);
    // Any click among its evidence: the developer clicked, not typed.
    assert_eq!(mixed.origin, Origin::DeveloperClick);
}

#[test]
fn ops_citing_ids_not_shown_are_rejected() {
    let mut l = Ledger::default();
    let mut shown = shown();
    // An agent's prompt and doppel's own act are not the developer's.
    shown.prompts.push(JournalEntry {
        author: Some(PromptAuthor::Agent),
        ..typed(20, "s9", 4)
    });
    shown.episodes.push(Episode {
        kind: EpisodeKind::Act,
        actor: Actor::Doppel,
        ..clicked(21, 4)
    });
    let ops = DoppelOps {
        ops: vec![
            lesson("Uses pnpm", "habit", &["P1", "P99"]),
            lesson("Acts on CI", "values", &["E5", "E77"]),
            lesson("Uses yarn", "habit", &["P1", "X1"]),
            lesson("Uses bun", "habit", &["P3", "P20"]),
            lesson("Acts on merges", "values", &["E5", "E21"]),
            lesson("Uses npm", "habit", &["P1", "L3"]),
        ],
        ..DoppelOps::default()
    };
    let r = apply_learning_ops(&mut l, &ops, &shown, NOW);
    assert_eq!(r.rejected, 6);
    assert!(l.lessons.is_empty());
    assert!(
        r.outcomes
            .iter()
            .all(|o| o.result == Err(Refusal::NotFound))
    );
    // A look's op is not a reflection's.
    let r = run(
        &mut l,
        vec![op("add", None, "Fix CI", "gap", &["P1", "P3"])],
    );
    assert_eq!(r.outcomes[0].result, Err(Refusal::NotHere));
}

#[test]
fn confirm_reaches_confirmed_only_at_three_cited_ids_in_two_sessions() {
    let mut l = Ledger::default();
    // One session, two days.
    run(
        &mut l,
        vec![lesson("Run the tests first", "habit", &["P1", "P7"])],
    );
    let id = only(&l, "Run the tests first").id;
    // A third thing from the same session: three cited, one session.
    let r = run(&mut l, vec![op("confirm", Some(&id), "", "", &["P8"])]);
    assert_eq!(r.changed, [(id.clone(), LessonState::Candidate)]);
    // Nothing new is no confirmation.
    let r = run(
        &mut l,
        vec![op("confirm", Some(&id), "", "", &["P1", "P8"])],
    );
    assert_eq!(r.outcomes[0].result, Err(Refusal::NoEvidence));
    // A habit is confirmed only by their words.
    let r = run(&mut l, vec![op("confirm", Some(&id), "", "", &["E5"])]);
    assert_eq!(r.rejected, 1);
    // Another session: confirmed. The id may be written as the prompt
    // shows it.
    let r = run(
        &mut l,
        vec![op("confirm", Some(&format!("L{id}")), "", "", &["P9"])],
    );
    assert_eq!(r.changed, [(id.clone(), LessonState::Confirmed)]);
    let lesson = only(&l, "Run the tests first");
    assert_eq!(lesson.evidence.len(), 4);
    assert_eq!(lesson.history.len(), 3);
    // At most one op per lesson in a run.
    let r = run(
        &mut l,
        vec![
            op("confirm", Some(&id), "", "", &["P3"]),
            op("contradict", Some(&id), "", "", &["S4"]),
        ],
    );
    assert_eq!(r.outcomes[1].result, Err(Refusal::Duplicate));
    assert_eq!(
        only(&l, "Run the tests first").state,
        LessonState::Confirmed
    );
}

#[test]
fn contradicted_lessons_reach_no_run() {
    let mut l = Ledger::default();
    run(
        &mut l,
        vec![lesson("Run the tests first", "habit", &["P1", "P3"])],
    );
    let id = only(&l, "Run the tests first").id;
    assert!(only(&l, "Run the tests first").reaches_runs());
    assert!(crate::doppel::lessons_section(&l).contains("Run the tests first"));
    let r = run(&mut l, vec![op("contradict", Some(&id), "", "", &["S4"])]);
    assert_eq!(r.changed, [(id.clone(), LessonState::Contradicted)]);
    let lesson = only(&l, "Run the tests first");
    assert_eq!(lesson.against, [Cited::Said(4)]);
    assert!(!lesson.reaches_runs() && !lesson.may_reach_writing_run());
    assert!(crate::doppel::lessons_section(&l).is_empty());
    // More evidence does not lift a contradiction.
    run(
        &mut l,
        vec![op("confirm", Some(&id), "", "", &["P7", "P9"])],
    );
    assert_eq!(
        only(&l, "Run the tests first").state,
        LessonState::Contradicted
    );
}

#[test]
fn narrow_keeps_history() {
    let mut l = Ledger::default();
    run(
        &mut l,
        vec![lesson("Run the tests first", "habit", &["P1", "P3"])],
    );
    let id = only(&l, "Run the tests first").id;
    // Narrowing needs new evidence.
    let r = run(
        &mut l,
        vec![op(
            "narrow",
            Some(&id),
            "Run the unit tests first",
            "",
            &["P1"],
        )],
    );
    assert_eq!(r.outcomes[0].result, Err(Refusal::NoEvidence));
    run(
        &mut l,
        vec![op(
            "narrow",
            Some(&id),
            "Run the unit tests first",
            "",
            &["P7"],
        )],
    );
    let lesson = only(&l, "Run the unit tests first");
    assert_eq!(lesson.state, LessonState::Narrowed);
    let texts: Vec<_> = lesson.history.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(texts, ["Run the tests first", "Run the unit tests first"]);
    assert_eq!(lesson.history[1].evidence, [Cited::Prompt(7)]);
    // A lesson from before history: its old text is kept first.
    l.lessons.push(Lesson {
        id: "abc123".into(),
        text: "Acts on CI".into(),
        kind: "values".into(),
        created_at_ms: 5,
        ..Lesson::default()
    });
    run(
        &mut l,
        vec![op(
            "narrow",
            Some("abc123"),
            "Acts on CI on main",
            "",
            &["E5"],
        )],
    );
    let narrowed = only(&l, "Acts on CI on main");
    assert_eq!(narrowed.history[0].text, "Acts on CI");
    assert_eq!(narrowed.history[0].at_ms, 5);
    // Narrowing cites a click: it still rests on nobody it can name, so
    // it stays as unknown as it was.
    assert_eq!(narrowed.origin, Origin::Unknown);
    // History stays short.
    let mut long = only(&l, "Run the unit tests first");
    for n in 0..20 {
        remember(
            &mut long,
            LessonChange {
                at_ms: n,
                ..LessonChange::default()
            },
        );
    }
    assert_eq!(long.history.len(), MAX_HISTORY);
    assert_eq!(long.history.last().unwrap().at_ms, 19);
}

#[test]
fn a_lesson_the_developer_says_is_wrong_is_dropped_or_rewritten() {
    let mut l = Ledger::default();
    run(
        &mut l,
        vec![
            lesson("Prefers squash merges", "habit", &["P1", "P3"]),
            lesson("Run the tests first", "habit", &["P1", "P3"]),
            lesson("Acts on CI failures", "values", &["E5", "E6"]),
        ],
    );
    let squash = only(&l, "Prefers squash merges").id;
    let tests = only(&l, "Run the tests first").id;
    let ci = only(&l, "Acts on CI failures").id;
    // Their answer to the weekly message (S4): one lesson stops reaching
    // runs, one is rewritten from it, one is dropped.
    let r = run(
        &mut l,
        vec![
            op("contradict", Some(&squash), "", "", &["S4"]),
            op(
                "narrow",
                Some(&tests),
                "Run the tests first, only in the API",
                "",
                &["S4"],
            ),
            op("unlesson", Some(&ci), "", "", &[]),
        ],
    );
    assert!(r.outcomes.iter().all(|o| o.result.is_ok()), "{r:?}");
    assert!(!only(&l, "Prefers squash merges").reaches_runs());
    assert_eq!(
        only(&l, "Run the tests first, only in the API").state,
        LessonState::Narrowed
    );
    assert_eq!(r.dropped, std::slice::from_ref(&ci));
    assert!(l.lessons.iter().all(|x| x.id != ci));
}

#[test]
fn a_reply_to_the_weekly_message_makes_reflection_due_at_once() {
    let l = Ledger {
        last_reflect_ms: NOW,
        ..Ledger::default()
    };
    assert!(!reflection_due(&l, 1, false, false, NOW + 60_000));
    assert!(reflection_due(&l, 1, false, true, NOW + 60_000));
    // Not before a failed reflection's retry time.
    let retrying = Ledger {
        reflect_retry_at_ms: NOW + HOUR_MS,
        ..l
    };
    assert!(!reflection_due(&retrying, 1, false, true, NOW + 60_000));
}

#[test]
fn may_reach_writing_run_only_for_typed_evidence() {
    let mut l = Ledger::default();
    run(
        &mut l,
        vec![
            lesson("Run the tests first", "habit", &["P1", "P3"]),
            lesson("Acts on CI failures", "values", &["P1", "P3"]),
        ],
    );
    assert!(only(&l, "Run the tests first").may_reach_writing_run());
    // Not a habit: only how doppel tells them.
    assert!(!only(&l, "Acts on CI failures").may_reach_writing_run());
    let base = only(&l, "Run the tests first");
    let clicked = Lesson {
        origin: Origin::DeveloperClick,
        ..base.clone()
    };
    assert!(!clicked.may_reach_writing_run());
    let model = Lesson {
        origin: Origin::ModelFromProject,
        ..base.clone()
    };
    assert!(!model.may_reach_writing_run());
    let unknown = Lesson {
        origin: Origin::Unknown,
        ..base
    };
    assert!(!unknown.may_reach_writing_run());
}

#[test]
fn legacy_lessons_load_as_unconfirmed_with_unknown_origin_and_never_reach_a_writing_run() {
    let old: Lesson = serde_json::from_value(serde_json::json!({
        "id": "a1b2c3", "text": "Prefers small commits", "kind": "habit",
        "createdAtMs": 1, "updatedAtMs": 1
    }))
    .unwrap();
    assert_eq!(old.state, LessonState::Candidate);
    assert_eq!(old.origin, Origin::Unknown);
    assert!(old.evidence.is_empty() && old.history.is_empty());
    assert!(!old.reaches_runs() && !old.may_reach_writing_run());
    // A whole old ledger loads with its lessons, and none reaches a run.
    let ledger: Ledger = serde_json::from_value(serde_json::json!({
        "lessons": [{"id": "a1b2c3", "text": "Prefers small commits", "kind": "habit"}]
    }))
    .unwrap();
    assert_eq!(ledger.lessons.len(), 1);
    assert!(crate::doppel::lessons_section(&ledger).is_empty());
    // A reflection confirming it with typed words does not make it theirs.
    let mut l = ledger;
    run(
        &mut l,
        vec![op("confirm", Some("a1b2c3"), "", "", &["P1", "P3", "P9"])],
    );
    let confirmed = only(&l, "Prefers small commits");
    assert_eq!(confirmed.state, LessonState::Confirmed);
    assert_eq!(confirmed.origin, Origin::Unknown);
    assert!(!confirmed.may_reach_writing_run());
}

#[test]
fn stored_lesson_text_is_redacted() {
    let mut l = Ledger::default();
    run(
        &mut l,
        vec![lesson(
            &format!("Pastes keys like {KEY} into prompts"),
            "habit",
            &["P1", "P3"],
        )],
    );
    let lesson = &l.lessons[0];
    assert!(!lesson.text.contains(KEY), "{}", lesson.text);
    assert!(lesson.history.iter().all(|c| !c.text.contains(KEY)));
    let id = lesson.id.clone();
    run(
        &mut l,
        vec![op(
            "narrow",
            Some(&id),
            &format!("Pastes {KEY} only into tests"),
            "",
            &["P7"],
        )],
    );
    assert!(l.lessons[0].history.iter().all(|c| !c.text.contains(KEY)));
    assert!(!l.lessons[0].text.contains(KEY));
}

#[test]
fn reflection_due_on_typed_prompts_without_any_card_verdict() {
    let l = Ledger {
        last_reflect_ms: NOW,
        ..Ledger::default()
    };
    assert!(l.memory.iter().all(|m| m.response == Response::None));
    // Five things they did, and a day: due.
    assert!(!reflection_due(&l, 5, false, false, NOW + DAY_MS));
    assert!(reflection_due(&l, 5, false, false, NOW + DAY_MS + 1));
    // Fewer: only after a week.
    assert!(!reflection_due(&l, 4, false, false, NOW + 3 * DAY_MS));
    assert!(reflection_due(&l, 1, false, false, NOW + 7 * DAY_MS + 1));
    // Nothing at all: never.
    assert!(!reflection_due(&l, 0, false, false, NOW + 90 * DAY_MS));
}

#[test]
fn a_correction_in_the_chat_makes_reflection_due_within_the_hour() {
    let l = Ledger {
        last_reflect_ms: NOW,
        ..Ledger::default()
    };
    assert!(!reflection_due(&l, 1, true, false, NOW + 59 * 60 * 1000));
    assert!(reflection_due(&l, 1, true, false, NOW + HOUR_MS));
}

#[test]
fn reflection_due_respects_the_retry_stamp() {
    let l = Ledger {
        last_reflect_ms: NOW,
        reflect_retry_at_ms: NOW + 2 * DAY_MS,
        ..Ledger::default()
    };
    assert!(!reflection_due(&l, 50, true, false, NOW + DAY_MS + 1));
    assert!(reflection_due(&l, 50, true, false, NOW + 2 * DAY_MS));
}

#[test]
fn look_runs_still_cannot_write_lessons() {
    let mut l = Ledger::default();
    let ops = DoppelOps {
        ops: vec![
            lesson("Run the tests first", "habit", &["P1", "P3"]),
            op("confirm", Some("abc123"), "", "", &["P1"]),
            op("narrow", Some("abc123"), "x", "", &["P1"]),
            op("contradict", Some("abc123"), "", "", &["P1"]),
            op("unlesson", Some("abc123"), "", "", &[]),
        ],
        ..DoppelOps::default()
    };
    l.lessons.push(Lesson {
        id: "abc123".into(),
        text: "Acts on CI".into(),
        kind: "values".into(),
        ..Lesson::default()
    });
    let before = l.lessons.clone();
    let r = l.apply_ops(&ops, LedgerLimits::default(), NOW);
    assert_eq!(r.rejected, 5);
    assert_eq!(l.lessons, before);
}

#[test]
fn the_lessons_stay_few() {
    let mut l = Ledger::default();
    for n in 0..MAX_LESSONS {
        l.lessons.push(Lesson {
            id: format!("{n:06x}"),
            text: format!("lesson number {n}"),
            kind: "values".into(),
            ..Lesson::default()
        });
    }
    let r = run(
        &mut l,
        vec![lesson("One more lesson", "habit", &["P1", "P3"])],
    );
    assert_eq!(r.outcomes[0].result, Err(Refusal::Full));
    assert_eq!(l.lessons.len(), MAX_LESSONS);
    // The same thing again is not a second lesson.
    let mut l = Ledger::default();
    run(
        &mut l,
        vec![lesson("Acts on CI failures", "values", &["E5", "E6"])],
    );
    let r = run(
        &mut l,
        vec![lesson("acts on ci failures!", "values", &["P1", "P3"])],
    );
    assert_eq!(r.outcomes[0].result, Err(Refusal::Duplicate));
}

// The reflection's prompt (L3).

use crate::doppel::effects::{EffectState, SaidVerdict, VerdictKind};
use crate::doppel::model::{ReplyCertainty, Rule};
use crate::doppel::prompt::{
    REFLECT_CLICKS_SHOWN, REFLECT_PROMPTS_SHOWN, ReflectInput, build_reflect_prompt,
};

fn input<'a>(
    ledger: &'a Ledger,
    prompts: &'a [JournalEntry],
    said: &'a [SaidLine],
    episodes: &'a [Episode],
) -> ReflectInput<'a> {
    ReflectInput {
        project: "shop-api",
        ledger,
        prompts,
        said,
        episodes,
        now_ms: NOW + 10 * DAY_MS,
        offset_min: 0,
    }
}

fn verdict(
    message_seq: u64,
    kind: VerdictKind,
    note: Option<&str>,
    state: EffectState,
) -> SaidVerdict {
    SaidVerdict {
        message_seq,
        answered_seq: Some(2),
        item_id: Some("c1".into()),
        at_ms: NOW,
        verdict: kind,
        note: note.map(str::to_string),
        certainty: ReplyCertainty::Explicit,
        state,
    }
}

#[test]
fn reflect_prompt_shows_ids_and_hides_learned_mutes_as_instructions() {
    let mut l = Ledger::default();
    run(
        &mut l,
        vec![lesson("Run the tests first", "habit", &["P1", "P3"])],
    );
    let id = l.lessons[0].id.clone();
    l.rules = vec![
        Rule {
            id: "r00001".into(),
            text: "Answer in German".into(),
            ..Rule::default()
        },
        Rule {
            id: "r00002".into(),
            text: "Stopped raising Dependabot pull requests".into(),
            watch: Some("dependabot_prs".into()),
            learned: true,
            ..Rule::default()
        },
    ];
    let shown = shown();
    let mut card = clicked(5, 0);
    card.text = "CI is red on main".into();
    card.category = Some("ci".into());
    let episodes = [card];
    let said = said_lines(&shown.said, &[], |_| None);
    let p = build_reflect_prompt(&input(&l, &shown.prompts, &said, &episodes));
    assert!(
        p.starts_with("# Project\nshop-api\n\n# What this run is for\n"),
        "{p}"
    );
    assert!(
        p.contains(&format!(
            "- L{id} [habit, this project, unconfirmed] Run the tests first (from P1, P3)\n"
        )),
        "{p}"
    );
    assert!(
        p.contains("- P1 Mon 2026-11-30 00:53 (agent, session s1): prompt 1\n"),
        "{p}"
    );
    assert!(p.contains("(agent, session s1): prompt 1\n"), "{p}");
    assert!(p.contains("- S4 Tue 2026-12-01 00:53: message 4\n"), "{p}");
    assert!(p.contains(": message 4\n"), "{p}");
    assert!(
        p.contains("- E5 [ci] CI is red on main → turned it down\n"),
        "{p}"
    );
    // The developer's own instruction, never doppel's learned mute.
    assert!(p.contains(
        "# Standing instructions they gave you (never restate one as a lesson)\n- Answer in German\n"
    ));
    assert!(!p.contains("Dependabot"), "{p}");
    // An answer corrects a lesson in the same run.
    assert!(p.contains("their answer outranks every count"), "{p}");
    assert!(p.ends_with("At\nmost one op per lesson.\n"), "{p}");
}

#[test]
fn reflect_prompt_is_bounded() {
    let mut l = Ledger::default();
    for n in 0..MAX_LESSONS + 10 {
        l.lessons.push(Lesson {
            id: format!("{n:06x}"),
            text: "y".repeat(5000),
            kind: "values".into(),
            evidence: (0..30).map(Cited::Prompt).collect(),
            ..Lesson::default()
        });
    }
    let prompts: Vec<JournalEntry> = (0..500)
        .map(|n| JournalEntry {
            text: "p".repeat(5000),
            session: "s".repeat(500),
            ..typed(n, "s1", 0)
        })
        .collect();
    let messages: Vec<ThreadMessage> = (0..200)
        .map(|n| ThreadMessage {
            text: "m".repeat(5000),
            reply_to: Some(1),
            ..said(n, 1)
        })
        .collect();
    let said = said_lines(&messages, &[], |_| Some("a".repeat(5000)));
    assert_eq!(said.len(), REFLECT_SAID_SHOWN);
    let episodes: Vec<Episode> = (0..300)
        .map(|n| Episode {
            text: "e".repeat(5000),
            category: Some("c".repeat(500)),
            ..clicked(n, 0)
        })
        .collect();
    let p = build_reflect_prompt(&input(&l, &prompts, &said, &episodes));
    let lines = |prefix: &str| p.lines().filter(|l| l.starts_with(prefix)).count();
    assert_eq!(lines("- P"), REFLECT_PROMPTS_SHOWN);
    assert_eq!(lines("- S"), REFLECT_SAID_SHOWN);
    assert_eq!(lines("- E"), REFLECT_CLICKS_SHOWN);
    assert_eq!(lines("- L"), MAX_LESSONS);
    // The newest are the ones shown.
    assert!(p.contains("- P499 ") && !p.contains("- P379 "));
    assert!(p.contains("- E299 ") && !p.contains("- E239 "));
    let longest = p.lines().map(|l| l.chars().count()).max().unwrap();
    assert!(longest < 1000, "{longest}");
    assert!(p.chars().count() < 140_000, "{}", p.chars().count());
    assert!(p.contains("# Your job"));
}

#[test]
fn reflect_prompt_shows_the_correction_a_verdict_carries() {
    let l = Ledger::default();
    let messages = [
        ThreadMessage {
            reply_to: Some(2),
            text: "no, the timeout belongs in the client".into(),
            ..said(10, 1)
        },
        ThreadMessage {
            reply_to: Some(2),
            text: "actually that one was wrong".into(),
            ..said(11, 1)
        },
    ];
    let verdicts = [
        verdict(
            10,
            VerdictKind::Corrected,
            Some("the timeout belongs in the client"),
            EffectState::Applied,
        ),
        // Undone: not their verdict any more.
        verdict(11, VerdictKind::Wrong, None, EffectState::Undone),
    ];
    let said = said_lines(&messages, &verdicts, |seq| {
        (seq == 2).then(|| "Add a timeout to the payment webhook".to_string())
    });
    let p = build_reflect_prompt(&input(&l, &[], &said, &[]));
    assert!(
        p.contains(
            ", answering \"Add a timeout to the payment webhook\": no, the timeout belongs in \
             the client (corrected you; their correction: the timeout belongs in the client)\n"
        ),
        "{p}"
    );
    assert!(p.contains(": actually that one was wrong\n"), "{p}");
    assert!(!p.contains("said it was wrong"), "{p}");
}

// The weekly message (L5).

fn day_of(at: u64) -> String {
    format!("day{}", at.saturating_sub(NOW) / DAY_MS)
}

fn weekly(l: &Ledger, since: u64, counts: &LearningCounts) -> Option<WeeklyEntry> {
    let when = |c: Cited| match c {
        Cited::Prompt(seq) => Some(NOW + seq * DAY_MS),
        Cited::Said(seq) => Some(NOW + seq * DAY_MS),
        Cited::Episode(_) => None,
    };
    weekly_entry(l, since, counts, &when, &day_of)
}

fn changed(at: u64, state: LessonState, text: &str) -> LessonChange {
    LessonChange {
        at_ms: at,
        state,
        text: text.into(),
        evidence: vec![Cited::Prompt(9)],
    }
}

#[test]
fn nothing_changed_no_message() {
    let since = NOW + 7 * DAY_MS;
    assert!(weekly(&Ledger::default(), since, &LearningCounts::default()).is_none());
    // Lessons from before the week: nothing new.
    let l = Ledger {
        lessons: vec![Lesson {
            id: "old".into(),
            text: "Old lesson".into(),
            state: LessonState::Confirmed,
            created_at_ms: NOW,
            history: vec![changed(NOW + DAY_MS, LessonState::Confirmed, "Old lesson")],
            ..Lesson::default()
        }],
        ..Ledger::default()
    };
    assert!(weekly(&l, since, &LearningCounts::default()).is_none());
}

#[test]
fn the_message_lists_new_confirmed_narrowed_dropped() {
    let since = NOW + 7 * DAY_MS;
    let at = since + DAY_MS;
    let l = Ledger {
        lessons: vec![
            Lesson {
                id: "new".into(),
                text: "Runs everything with bun".into(),
                evidence: vec![Cited::Prompt(8), Cited::Prompt(9), Cited::Prompt(8)],
                created_at_ms: at,
                ..Lesson::default()
            },
            Lesson {
                id: "conf".into(),
                text: "Keeps CI green first".into(),
                state: LessonState::Confirmed,
                created_at_ms: NOW,
                history: vec![
                    changed(NOW, LessonState::Candidate, "Keeps CI green first"),
                    changed(at, LessonState::Confirmed, "Keeps CI green first"),
                ],
                ..Lesson::default()
            },
            Lesson {
                id: "narrow".into(),
                text: "Wants tests for backend changes".into(),
                state: LessonState::Narrowed,
                created_at_ms: NOW,
                history: vec![
                    changed(NOW, LessonState::Candidate, "Wants tests for every change"),
                    changed(at, LessonState::Narrowed, "Wants tests for backend changes"),
                ],
                ..Lesson::default()
            },
            Lesson {
                id: "drop".into(),
                text: "Ignores frontend refactors".into(),
                state: LessonState::Contradicted,
                created_at_ms: NOW,
                against: vec![Cited::Said(10)],
                history: vec![LessonChange {
                    at_ms: at,
                    state: LessonState::Contradicted,
                    text: "Ignores frontend refactors".into(),
                    evidence: vec![Cited::Said(10)],
                }],
                ..Lesson::default()
            },
        ],
        ..Ledger::default()
    };
    let counts = LearningCounts {
        deleted: 4,
        undone: 1,
        receipts: 9,
        ..LearningCounts::default()
    };
    let entry = weekly(&l, since, &counts).expect("a message");
    assert_eq!(
        entry.text,
        "What I picked up this week:\n\
         - New, not confirmed yet: Runs everything with bun (from what you typed on day8, day9)\n\
         - Confirmed: Keeps CI green first\n\
         - Narrowed: Wants tests for backend changes (was: Wants tests for every change)\n\
         - Dropped: Ignores frontend refactors; you said otherwise on day10\n\
         So far here: 4 lessons you deleted; 1 of 9 changes you undid."
    );
    assert_eq!(entry.lesson_ids, vec!["new", "conf", "narrow", "drop"]);
    assert!(!entry.text.contains('—'));
}
