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
        target: None,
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
fn a_kept_lesson_cannot_be_dropped_by_reflection() {
    let mut l = Ledger::default();
    run(
        &mut l,
        vec![
            lesson("Run the tests first", "habit", &["P1", "P3"]),
            lesson("Acts on CI failures", "values", &["E5", "E6"]),
        ],
    );
    let kept = only(&l, "Run the tests first").id;
    let other = only(&l, "Acts on CI failures").id;
    l.lessons
        .iter_mut()
        .find(|x| x.id == kept)
        .unwrap()
        .kept_at_ms = NOW;
    let r = run(
        &mut l,
        vec![
            op("unlesson", Some(&kept), "", "", &[]),
            op("unlesson", Some(&other), "", "", &[]),
        ],
    );
    assert_eq!(r.outcomes[0].result, Err(Refusal::Protected));
    assert_eq!(r.dropped, std::slice::from_ref(&other));
    assert!(l.lessons.iter().any(|x| x.id == kept));
    assert!(l.lessons.iter().all(|x| x.id != other));
}

#[test]
fn may_reach_writing_run_only_for_typed_evidence_or_kept() {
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
    // The developer's Keep makes it theirs.
    let kept = Lesson {
        origin: Origin::Unknown,
        kept_at_ms: NOW,
        ..base
    };
    assert!(kept.may_reach_writing_run());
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
    assert!(!reflection_due(&l, 5, false, NOW + DAY_MS));
    assert!(reflection_due(&l, 5, false, NOW + DAY_MS + 1));
    // Fewer: only after a week.
    assert!(!reflection_due(&l, 4, false, NOW + 3 * DAY_MS));
    assert!(reflection_due(&l, 1, false, NOW + 7 * DAY_MS + 1));
    // Nothing at all: never.
    assert!(!reflection_due(&l, 0, false, NOW + 90 * DAY_MS));
}

#[test]
fn a_correction_in_the_chat_makes_reflection_due_within_the_hour() {
    let l = Ledger {
        last_reflect_ms: NOW,
        ..Ledger::default()
    };
    assert!(!reflection_due(&l, 1, true, NOW + 59 * 60 * 1000));
    assert!(reflection_due(&l, 1, true, NOW + HOUR_MS));
}

#[test]
fn reflection_due_respects_the_retry_stamp() {
    let l = Ledger {
        last_reflect_ms: NOW,
        reflect_retry_at_ms: NOW + 2 * DAY_MS,
        ..Ledger::default()
    };
    assert!(!reflection_due(&l, 50, true, NOW + DAY_MS + 1));
    assert!(reflection_due(&l, 50, true, NOW + 2 * DAY_MS));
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
        target: None,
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

// Lines for the instruction file (L4a).

use crate::agent::AgentKind;
use crate::doppel::instructions::InstructionTarget;
use crate::doppel::{Convention, ConventionState};

fn target(text: &str) -> InstructionTarget {
    InstructionTarget {
        path: "AGENTS.md".into(),
        exists: !text.is_empty(),
        readers: vec![AgentKind::Codex],
        unseen_by: vec![AgentKind::ClaudeCode],
        text: text.into(),
    }
}

fn propose(
    ledger: &mut Ledger,
    file: &str,
    line: &str,
    evidence: &[&str],
    now: u64,
) -> LearningReport {
    let shown = Shown {
        target: Some(target(file)),
        ..shown()
    };
    apply_learning_ops(
        ledger,
        &DoppelOps {
            ops: vec![op("convention", None, line, "", evidence)],
            ..DoppelOps::default()
        },
        &shown,
        now,
    )
}

fn refused(r: &LearningReport) -> Refusal {
    match &r.outcomes[0].result {
        Err(refusal) => *refusal,
        Ok(id) => panic!("proposed {id}"),
    }
}

#[test]
fn a_convention_needs_three_typed_episodes_in_two_sessions() {
    let now = NOW + 10 * DAY_MS;
    let mut l = Ledger::default();
    // Two only.
    let r = propose(&mut l, "", "Run task fmt first.", &["P1", "P3"], now);
    assert_eq!(refused(&r), Refusal::NoEvidence);
    // Three, all in one session.
    let r = propose(&mut l, "", "Run task fmt first.", &["P1", "P2", "P7"], now);
    assert_eq!(refused(&r), Refusal::NoEvidence);
    // A click is not the developer's words.
    let r = propose(&mut l, "", "Run task fmt first.", &["P1", "P3", "E5"], now);
    assert_eq!(refused(&r), Refusal::NoEvidence);
    // An id the run was not shown.
    let r = propose(&mut l, "", "Run task fmt first.", &["P1", "P3", "P99"], now);
    assert_eq!(refused(&r), Refusal::NotFound);
    // No instruction file to write to: no line.
    let r = apply_learning_ops(
        &mut l,
        &DoppelOps {
            ops: vec![op(
                "convention",
                None,
                "Run task fmt first.",
                "",
                &["P1", "P3", "S4"],
            )],
            ..DoppelOps::default()
        },
        &shown(),
        now,
    );
    assert_eq!(refused(&r), Refusal::NotHere);
    // Already in the file.
    let r = propose(
        &mut l,
        "- run `task fmt` first\n",
        "Run task fmt first.",
        &["P1", "P3", "S4"],
        now,
    );
    assert_eq!(refused(&r), Refusal::Duplicate);
    assert!(l.conventions.is_empty());

    // Three typed things from two sessions: proposed, redacted, one line.
    let r = propose(
        &mut l,
        "# Agents\n",
        &format!("- Run task fmt first\n  (token {KEY})."),
        &["P9", "P1", "S4"],
        now,
    );
    let id = r.proposed.clone().expect("proposed");
    assert!(r.changed.is_empty() && r.dropped.is_empty() && r.rejected == 0);
    let c = &l.conventions[0];
    assert_eq!(c.id, id);
    assert_eq!(c.state, ConventionState::Proposed);
    assert!(!c.line.contains(KEY) && !c.line.contains('\n') && c.line.starts_with("Run task fmt"));
    assert_eq!(c.target, "AGENTS.md");
    // Oldest first, with when each was said.
    assert_eq!(
        c.evidence,
        vec![Cited::Prompt(1), Cited::Said(4), Cited::Prompt(9)]
    );
    assert_eq!(c.evidence_at_ms, vec![NOW, NOW + DAY_MS, NOW + 3 * DAY_MS]);
    assert_eq!(c.repeats_before, 3);
    assert_eq!(c.unseen_by, vec![AgentKind::ClaudeCode]);
    assert_eq!(learning_proposed(&l), Some(id));
    // No lesson came of it.
    assert!(l.lessons.is_empty());
}

fn learning_proposed(l: &Ledger) -> Option<String> {
    proposed_convention(l).map(|c| c.id.clone())
}

#[test]
fn a_declined_line_is_never_proposed_again() {
    let now = NOW + 10 * DAY_MS;
    let mut l = Ledger::default();
    let r = propose(&mut l, "", "Use bun, not npm.", &["P1", "P3", "S4"], now);
    let id = r.proposed.unwrap();
    let declined = answer_convention(&mut l, &format!("C{id}"), false, now + 1).unwrap();
    assert_eq!(declined.state, ConventionState::Declined);
    assert_eq!(declined.answered_at_ms, now + 1);
    // Answered once only.
    assert_eq!(
        answer_convention(&mut l, &id, true, now + 2).unwrap_err(),
        Refusal::WrongState
    );
    assert_eq!(
        answer_convention(&mut l, "zzzzzz", true, now).unwrap_err(),
        Refusal::NotFound
    );
    // Months later, worded a little differently: still no.
    let later = now + 90 * DAY_MS;
    let r = propose(&mut l, "", "use BUN not npm", &["P1", "P3", "S4"], later);
    assert_eq!(refused(&r), Refusal::TurnedDown);
    assert_eq!(l.conventions.len(), 1);
    assert!(proposed_convention(&l).is_none());
    // An allowed one is accepted, and the same line is not proposed twice.
    let r = propose(&mut l, "", "Write tests first.", &["P1", "P3", "S4"], later);
    let id = r.proposed.unwrap();
    assert_eq!(
        answer_convention(&mut l, &id, true, later).unwrap().state,
        ConventionState::Accepted
    );
    let r = propose(
        &mut l,
        "",
        "Write tests first!",
        &["P1", "P3", "S4"],
        later + 30 * DAY_MS,
    );
    assert_eq!(refused(&r), Refusal::Duplicate);
}

#[test]
fn one_proposal_a_week() {
    let now = NOW + 10 * DAY_MS;
    let mut l = Ledger::default();
    let first = propose(&mut l, "", "Use bun.", &["P1", "P3", "S4"], now)
        .proposed
        .unwrap();
    // While it waits for an answer, nothing else is proposed, even later.
    let r = propose(
        &mut l,
        "",
        "Write tests first.",
        &["P1", "P3", "S4"],
        now + 8 * DAY_MS,
    );
    assert_eq!(refused(&r), Refusal::Full);
    answer_convention(&mut l, &first, false, now + DAY_MS).unwrap();
    // Answered, but still within the week.
    let r = propose(
        &mut l,
        "",
        "Write tests first.",
        &["P1", "P3", "S4"],
        now + 6 * DAY_MS,
    );
    assert_eq!(refused(&r), Refusal::Full);
    // A week on: the next one.
    let r = propose(
        &mut l,
        "",
        "Write tests first.",
        &["P1", "P3", "S4"],
        now + 7 * DAY_MS,
    );
    assert!(r.proposed.is_some());
    // Two in one run: the second waits.
    let mut l = Ledger::default();
    let shown = Shown {
        target: Some(target("")),
        ..shown()
    };
    let r = apply_learning_ops(
        &mut l,
        &DoppelOps {
            ops: vec![
                op("convention", None, "Use bun.", "", &["P1", "P3", "S4"]),
                op(
                    "convention",
                    None,
                    "Write tests first.",
                    "",
                    &["P1", "P3", "S4"],
                ),
            ],
            ..DoppelOps::default()
        },
        &shown,
        now,
    );
    assert_eq!(l.conventions.len(), 1);
    assert_eq!(r.rejected, 1);
}

#[test]
fn the_convention_question_is_exact() {
    let c = Convention {
        id: "a1b2c3".into(),
        line: "Run task fmt before committing.".into(),
        target: "AGENTS.md".into(),
        evidence: vec![Cited::Prompt(1), Cited::Prompt(2), Cited::Said(4)],
        evidence_at_ms: vec![NOW, NOW + 60_000, NOW + 2 * DAY_MS],
        unseen_by: vec![AgentKind::ClaudeCode, AgentKind::OpenCode],
        ..Convention::default()
    };
    let q = convention_question(&c, NOW + 3 * DAY_MS, 0);
    let day =
        |ms: u64| crate::usage::time::short_day_label(ms as i64, (NOW + 3 * DAY_MS) as i64, 0);
    assert_eq!(
        q,
        format!(
            "Write this down for your agents? You told them this 3 times ({}, {}): \"Run task fmt \
             before committing\". I'd add it to AGENTS.md with a pull request that changes only \
             that line. Claude Code and OpenCode won't read it there.",
            day(NOW),
            day(NOW + 2 * DAY_MS)
        )
    );
    assert!(!q.contains('—'));
}

#[test]
fn a_merged_pr_marks_the_convention_merged() {
    use crate::doppel::FixPr;
    let pr = |number: u64, state: &str| FixPr {
        number,
        state: state.into(),
        checks: "none".into(),
        ..FixPr::default()
    };
    let line = |id: &str, branch: &str, state: ConventionState| Convention {
        id: id.into(),
        line: format!("Line {id}."),
        target: "AGENTS.md".into(),
        branch: Some(branch.into()),
        state,
        answered_at_ms: NOW,
        ..Convention::default()
    };
    let mut l = Ledger {
        conventions: vec![
            line("a1", "doppel/convention-a1", ConventionState::Opened),
            line("b2", "doppel/convention-b2", ConventionState::Opened),
            line("c3", "doppel/convention-c3", ConventionState::Failed),
            line("d4", "doppel/convention-d4", ConventionState::Declined),
        ],
        ..Ledger::default()
    };
    assert_eq!(awaited_convention_branches(&l, 8).len(), 3);
    let told = note_convention_prs(
        &mut l,
        &[
            ("doppel/convention-a1".into(), pr(5, "merged")),
            ("doppel/convention-b2".into(), pr(6, "closed")),
            // A line left to the developer that they opened themselves.
            ("doppel/convention-c3".into(), pr(7, "open")),
            // Declined stays declined.
            ("doppel/convention-d4".into(), pr(8, "merged")),
        ],
        NOW + DAY_MS,
    );
    let state = |id: &str| l.conventions.iter().find(|c| c.id == id).unwrap().state;
    assert_eq!(state("a1"), ConventionState::Merged);
    assert_eq!(l.conventions[0].merged_at_ms, NOW + DAY_MS);
    assert_eq!(state("b2"), ConventionState::Declined);
    assert_eq!(state("c3"), ConventionState::Opened);
    assert_eq!(state("d4"), ConventionState::Declined);
    assert_eq!(
        told,
        vec![
            "Pull request #5 was merged: your agents now read \"Line a1.\" in AGENTS.md."
                .to_string(),
            "Pull request #6 with the line \"Line b2.\" was closed without merging. I won't \
             propose it again."
                .to_string(),
        ]
    );
    // Seen again unchanged: nothing more to say; only c3 is still awaited.
    assert!(
        note_convention_prs(
            &mut l,
            &[("doppel/convention-a1".into(), pr(5, "merged"))],
            NOW
        )
        .is_empty()
    );
    assert_eq!(
        awaited_convention_branches(&l, 8),
        vec!["doppel/convention-c3"]
    );
    // A declined line is never proposed again, also after its PR was closed.
    let r = propose(
        &mut l,
        "",
        "Line b2.",
        &["P1", "P3", "S4"],
        NOW + 30 * DAY_MS,
    );
    assert_eq!(refused(&r), Refusal::TurnedDown);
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
    // Lessons from before the week, and a line merged long ago: nothing new.
    let l = Ledger {
        lessons: vec![Lesson {
            id: "old".into(),
            text: "Old lesson".into(),
            state: LessonState::Confirmed,
            created_at_ms: NOW,
            history: vec![changed(NOW + DAY_MS, LessonState::Confirmed, "Old lesson")],
            ..Lesson::default()
        }],
        conventions: vec![Convention {
            id: "c1".into(),
            line: "Use bun.".into(),
            target: "AGENTS.md".into(),
            state: ConventionState::Merged,
            merged_at_ms: NOW,
            ..Convention::default()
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
        added: 1,
        declined: 2,
        reverted: 0,
        kept: 3,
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
         So far here: 1 lines written down, 2 you said no to, 0 taken out again;\n\
         3 lessons you kept, 4 you deleted; 1 of 9 changes you undid."
    );
    assert_eq!(entry.lesson_ids, vec!["new", "conf", "narrow", "drop"]);
    assert!(entry.convention_ids.is_empty());
    assert!(!entry.text.contains('—'));
}

#[test]
fn an_untested_convention_says_so() {
    let since = NOW + 7 * DAY_MS;
    let line = |id: &str, sessions_after: u32| Convention {
        id: id.into(),
        line: format!("Use {id}."),
        target: "AGENTS.md".into(),
        state: ConventionState::Merged,
        merged_at_ms: since + DAY_MS,
        repeats_before: 4,
        repeats_after: vec![Cited::Prompt(30)],
        sessions_after,
        ..Convention::default()
    };
    let l = Ledger {
        conventions: vec![line("bun", 0), line("tabs", 3)],
        ..Ledger::default()
    };
    let entry = weekly(&l, since, &LearningCounts::default()).expect("a line was added");
    let lines: Vec<&str> = entry.text.lines().collect();
    assert_eq!(
        lines[1],
        "- \"Use bun\" is in AGENTS.md since day8; no sessions since, so it is untested."
    );
    assert_eq!(
        lines[2],
        "- \"Use tabs\" is in AGENTS.md since day8. Since then you typed it again 1 times in 3 \
         sessions; in the two weeks before, 4 times. Which of your prompts repeat it is doppel's \
         judgment."
    );
    assert_eq!(entry.convention_ids, vec!["bun", "tabs"]);
    assert!(entry.lesson_ids.is_empty());
}

/// Plan 70 L8: what a shadow run found is said in that week's message, by
/// code, with the lesson in its menu; an older check is not repeated.
#[test]
fn a_lesson_tested_this_week_is_said_with_its_counts() {
    let since = NOW + 7 * DAY_MS;
    let tested = |id: &str, last_ms: u64| Lesson {
        id: id.into(),
        text: format!("Wants {id} first."),
        state: LessonState::Confirmed,
        created_at_ms: NOW,
        credit: crate::doppel::LessonCredit {
            checked: 3,
            differed: 1,
            last_ms,
        },
        ..Lesson::default()
    };
    let l = Ledger {
        lessons: vec![tested("tests", since + DAY_MS), tested("docs", since - 1)],
        ..Ledger::default()
    };
    let entry = weekly(&l, since, &LearningCounts::default()).expect("a lesson was tested");
    assert_eq!(
        entry.text.lines().nth(1),
        Some(
            "- Tested: Wants tests first. I ran 3 looks again without it, and 1 decided differently."
        )
    );
    assert_eq!(entry.lesson_ids, vec!["tests"]);
    assert!(!entry.text.contains("docs"));
}

#[test]
fn keep_confirms_and_marks_kept() {
    let mut l = Ledger::default();
    let r = run(
        &mut l,
        vec![lesson(
            "Prefers small pull requests",
            "habit",
            &["P1", "P3"],
        )],
    );
    let id = r.changed[0].0.clone();
    assert_eq!(
        only(&l, "Prefers small pull requests").state,
        LessonState::Candidate
    );
    assert!(keep_lesson(&mut l, &id, NOW + 20 * DAY_MS));
    let kept = only(&l, "Prefers small pull requests");
    assert_eq!(kept.state, LessonState::Confirmed);
    assert_eq!(kept.kept_at_ms, NOW + 20 * DAY_MS);
    assert!(kept.may_reach_writing_run());
    assert_eq!(kept.history.last().unwrap().state, LessonState::Confirmed);
    assert!(!keep_lesson(&mut l, "nope", NOW));
    // Counted as kept; nothing about it was a model's.
    let c = counts(&l, 2, (5, 1));
    assert_eq!((c.kept, c.deleted, c.created), (1, 2, 3));
    assert_eq!((c.receipts, c.undone), (5, 1));
    // Kept this week is the developer's own act, not "confirmed".
    let entry = weekly(&l, NOW + 15 * DAY_MS, &c);
    assert!(entry.is_none_or(|e| !e.text.contains("Confirmed:")));
}

// Proof (L7).

/// A line merged on day 2 (after P1..P3, before the rest of `shown()`'s
/// prompts), with id `c0ffee` (starts with a hex `c`).
fn merged_line() -> Ledger {
    Ledger {
        conventions: vec![Convention {
            id: "c0ffee".into(),
            line: "Use bun, not npm.".into(),
            target: "AGENTS.md".into(),
            state: ConventionState::Merged,
            merged_at_ms: NOW + 2 * DAY_MS - 1,
            ..Convention::default()
        }],
        ..Ledger::default()
    }
}

fn recur_op(id: &str, evidence: &[&str]) -> DoppelOp {
    op("recur", Some(id), "", "", evidence)
}

fn recur_with(ledger: &mut Ledger, shown: &Shown, ops: Vec<DoppelOp>) -> LearningReport {
    apply_learning_ops(
        ledger,
        &DoppelOps {
            ops,
            ..DoppelOps::default()
        },
        shown,
        NOW + 30 * DAY_MS,
    )
}

#[test]
fn recur_counts_only_episodes_after_the_merge() {
    let mut l = merged_line();
    let mut seen = shown();
    // P10 is 20 days after the merge: past the two weeks it is measured on.
    seen.prompts.push(typed(10, "s4", 22));
    // Before the merge (P1, day 0): refused whole.
    let r = recur_with(&mut l, &seen, vec![recur_op("Cc0ffee", &["P8", "P1"])]);
    assert_eq!(refused(&r), Refusal::NoEvidence);
    assert!(l.conventions[0].repeats_after.is_empty());
    // A message to doppel is not a prompt to an agent; too late is too late.
    for evidence in [&["S4"][..], &["P10"], &[]] {
        let r = recur_with(&mut l, &seen, vec![recur_op("Cc0ffee", evidence)]);
        assert_eq!(refused(&r), Refusal::NoEvidence, "{evidence:?}");
    }
    // After the merge: counted, by `C<id>` or the bare id; never twice.
    let r = recur_with(&mut l, &seen, vec![recur_op("Cc0ffee", &["P8"])]);
    assert_eq!(
        r.recurred,
        vec![("c0ffee".to_string(), vec![Cited::Prompt(8)])]
    );
    assert!(r.changed_anything());
    let r = recur_with(&mut l, &seen, vec![recur_op("c0ffee", &["P8", "P9"])]);
    assert_eq!(
        r.recurred,
        vec![("c0ffee".to_string(), vec![Cited::Prompt(9)])]
    );
    let r = recur_with(&mut l, &seen, vec![recur_op("Cc0ffee", &["P9"])]);
    assert_eq!(refused(&r), Refusal::Duplicate);
    assert_eq!(
        l.conventions[0].repeats_after,
        vec![Cited::Prompt(8), Cited::Prompt(9)]
    );
    // One op per line in a run.
    let mut fresh = merged_line();
    let r = recur_with(
        &mut fresh,
        &seen,
        vec![recur_op("Cc0ffee", &["P8"]), recur_op("Cc0ffee", &["P9"])],
    );
    assert_eq!(r.outcomes[1].result, Err(Refusal::Duplicate));
    // Only a line that was merged; never one that does not exist.
    for state in [
        ConventionState::Proposed,
        ConventionState::Opened,
        ConventionState::Reverted,
        ConventionState::Declined,
    ] {
        let mut other = merged_line();
        other.conventions[0].state = state;
        let r = recur_with(&mut other, &seen, vec![recur_op("Cc0ffee", &["P8"])]);
        assert_eq!(refused(&r), Refusal::WrongState, "{state:?}");
    }
    let r = recur_with(&mut l, &seen, vec![recur_op("Cabc123", &["P8"])]);
    assert_eq!(refused(&r), Refusal::NotFound);
    // A look cannot do it.
    let mut look = merged_line();
    let applied = look.apply_ops(
        &DoppelOps {
            ops: vec![recur_op("Cc0ffee", &["P8"])],
            ..DoppelOps::default()
        },
        LedgerLimits::default(),
        NOW + 30 * DAY_MS,
    );
    assert!(look.conventions[0].repeats_after.is_empty());
    assert_eq!(applied.rejected, 1);
}

#[test]
fn sessions_after_counts_sessions_with_a_typed_prompt() {
    let merged = NOW + 2 * DAY_MS - 1;
    let agent = JournalEntry {
        author: Some(PromptAuthor::Agent),
        ..typed(20, "s5", 3)
    };
    let unknown = JournalEntry {
        author: None,
        ..typed(21, "s6", 3)
    };
    let prompts = vec![
        typed(1, "s1", 0),   // before the merge
        typed(8, "s1", 2),   // after
        typed(11, "s1", 4),  // the same session again
        typed(9, "s3", 3),   // another session
        typed(12, "s4", 20), // past the two weeks
        agent,
        unknown,
    ];
    assert_eq!(sessions_after(&prompts, merged), 2);
    assert_eq!(sessions_after(&prompts, 0), 0);
    assert_eq!(sessions_after(&[], merged), 0);
    // Code keeps the count; it only grows, and only on a merged line.
    let mut l = merged_line();
    assert_eq!(
        counting_sessions(&l, merged + DAY_MS),
        vec![("c0ffee".to_string(), merged)]
    );
    assert!(counting_sessions(&l, merged + RECURRENCE_WINDOW_MS + 2 * DAY_MS).is_empty());
    assert!(note_sessions_after(&mut l, "c0ffee", 2));
    assert!(!note_sessions_after(&mut l, "c0ffee", 1));
    assert_eq!(l.conventions[0].sessions_after, 2);
    l.conventions[0].state = ConventionState::Reverted;
    assert!(!note_sessions_after(&mut l, "c0ffee", 5));
    assert!(counting_sessions(&l, merged + DAY_MS).is_empty());
    // Reverted is only ever a merged line's next state.
    let mut m = merged_line();
    assert!(mark_reverted(&mut m, "c0ffee"));
    assert_eq!(m.conventions[0].state, ConventionState::Reverted);
    assert!(!mark_reverted(&mut m, "c0ffee"));
}

#[test]
fn a_convention_id_starting_with_c_is_found_with_or_without_its_prefix() {
    for written in ["Cc0ffee", "c0ffee", " Cc0ffee "] {
        let mut l = merged_line();
        l.conventions[0].state = ConventionState::Proposed;
        let c = answer_convention(&mut l, written, false, NOW).unwrap();
        assert_eq!(
            (c.id.as_str(), c.state),
            ("c0ffee", ConventionState::Declined),
            "{written}"
        );
    }
    assert_eq!(convention_id("cc0ffe"), "cc0ffe");
    assert_eq!(convention_id("ab12cd"), "ab12cd");
}
