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
fn a_lesson_rests_on_something_the_developer_did_and_a_habit_on_their_words() {
    let mut l = Ledger::default();
    let r = run(
        &mut l,
        vec![
            // Nothing from thin air.
            lesson("Use pnpm", "habit", &[]),
            // A click says nothing about how they want work done.
            lesson("Keep the old parser", "habit", &["P1", "E6"]),
            // A kind and a sentence are needed.
            lesson("Squash merges", "chore", &["P7", "P9"]),
            lesson("", "habit", &["P7", "P9"]),
        ],
    );
    assert_eq!(r.rejected, 4, "{:?}", r.outcomes);
    assert_eq!(r.outcomes[0].result, Err(Refusal::NoEvidence));
    assert_eq!(r.outcomes[1].result, Err(Refusal::NoEvidence));
    assert!(l.lessons.is_empty());
    // How often, and on how many days, is the reflection's to weigh: code
    // takes one remark, twice in one session, or words and a message.
    let mut no_mode = lesson("Answer in German", "habit", &["P2", "S4"]);
    no_mode.mode = None;
    let r = run(
        &mut l,
        vec![
            lesson("Run the tests first", "habit", &["P1", "P2"]),
            lesson("Use pnpm", "habit", &["P9"]),
            no_mode,
        ],
    );
    assert_eq!(r.rejected, 0, "{:?}", r.outcomes);
    for text in ["Run the tests first", "Use pnpm", "Answer in German"] {
        let lesson = only(&l, text);
        assert_eq!(lesson.origin, Origin::DeveloperTyped);
        assert_eq!(lesson.created_at_ms, NOW + 10 * DAY_MS);
        assert!(lesson.reaches_runs());
    }
    let german = only(&l, "Answer in German");
    assert_eq!(german.evidence, [Cited::Prompt(2), Cited::Said(4)]);
    // Last borne out when the newest thing it cites happened.
    assert_eq!(german.updated_at_ms, NOW + DAY_MS);
    assert_eq!(r.changed.len(), 3);
}

#[test]
fn a_lesson_from_clicks_says_so_in_its_origin() {
    let mut l = Ledger::default();
    let r = run(
        &mut l,
        vec![
            lesson("Acts on CI failures", "values", &["E5", "E6"]),
            lesson("Turns down refactor ideas", "avoids", &["P1", "E6"]),
        ],
    );
    assert_eq!(r.rejected, 0, "{:?}", r.outcomes);
    assert_eq!(
        only(&l, "Acts on CI failures").origin,
        Origin::DeveloperClick
    );
    // Any click among its evidence: the developer clicked, not typed.
    let mixed = only(&l, "Turns down refactor ideas");
    assert_eq!(mixed.origin, Origin::DeveloperClick);
    assert!(mixed.reaches_runs() && !mixed.may_reach_writing_run());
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
    // A look's op is not a reflection's, nor are the old lesson states.
    let r = run(
        &mut l,
        vec![
            op("add", None, "Fix CI", "gap", &["P1", "P3"]),
            op("confirm", None, "", "", &["P1"]),
        ],
    );
    assert!(r.outcomes.iter().all(|o| o.result == Err(Refusal::NotHere)));
}

#[test]
fn a_lesson_with_an_id_is_borne_out_again_or_rewritten() {
    let mut l = Ledger::default();
    run(
        &mut l,
        vec![
            lesson("Run the tests first", "habit", &["P1", "P3"]),
            lesson("Acts on CI failures", "values", &["E5"]),
        ],
    );
    let id = only(&l, "Run the tests first").id;
    let grow = |note: &str, evidence: &[&str]| op("lesson", Some(&id), note, "", evidence);
    // Nothing it does not cite yet, or a click behind a habit: refused.
    let r = run(&mut l, vec![grow("", &["P1"])]);
    assert_eq!(r.outcomes[0].result, Err(Refusal::NoEvidence));
    let r = run(&mut l, vec![grow("", &["E5"])]);
    assert_eq!(r.outcomes[0].result, Err(Refusal::NoEvidence));
    // Borne out again; the id may be written as the prompt shows it.
    let r = run(
        &mut l,
        vec![op("lesson", Some(&format!("L{id}")), "", "", &["P9"])],
    );
    assert_eq!(r.changed, std::slice::from_ref(&id));
    let lesson = only(&l, "Run the tests first");
    assert_eq!(lesson.evidence.len(), 3);
    assert_eq!(lesson.updated_at_ms, NOW + 3 * DAY_MS);
    assert!(l.unlearned.is_empty());
    // Rewritten: the old sentence is kept for the weekly message, with
    // what changed it.
    let r = run(&mut l, vec![grow("Run the unit tests first", &["P7"])]);
    assert_eq!(r.changed, std::slice::from_ref(&id));
    let lesson = only(&l, "Run the unit tests first");
    assert_eq!(lesson.id, id);
    assert_eq!(lesson.evidence.len(), 4);
    // The newest thing it rests on stays the newest.
    assert_eq!(lesson.updated_at_ms, NOW + 3 * DAY_MS);
    assert_eq!(
        l.unlearned,
        [Unlearned {
            id: id.clone(),
            text: "Run the tests first".into(),
            at_ms: NOW + 10 * DAY_MS,
            because: vec![Cited::Prompt(7)],
        }]
    );
    // Not to a sentence another lesson has.
    let r = run(&mut l, vec![grow("acts on CI failures!", &["P8"])]);
    assert_eq!(r.outcomes[0].result, Err(Refusal::Duplicate));
    // At most one op per lesson in a run.
    let r = run(
        &mut l,
        vec![
            grow("", &["P8"]),
            op("unlesson", Some(&id), "", "", &["S4"]),
        ],
    );
    assert_eq!(r.outcomes[1].result, Err(Refusal::Duplicate));
    assert!(l.lessons.iter().any(|x| x.id == id));
    // An unknown id.
    let r = run(&mut l, vec![op("lesson", Some("ffffff"), "", "", &["P3"])]);
    assert_eq!(r.outcomes[0].result, Err(Refusal::NotFound));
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
    // Their answer to the weekly message (S4): one lesson is dropped
    // because of it, one rewritten from it, one dropped as nothing bears it
    // out any more.
    let r = run(
        &mut l,
        vec![
            op("unlesson", Some(&squash), "", "", &["S4"]),
            op(
                "lesson",
                Some(&tests),
                "Run the tests first, only in the API",
                "",
                &["S4"],
            ),
            op("unlesson", Some(&ci), "", "", &[]),
        ],
    );
    assert!(r.outcomes.iter().all(|o| o.result.is_ok()), "{r:?}");
    assert_eq!(r.dropped, [squash.clone(), ci.clone()]);
    assert_eq!(r.changed, std::slice::from_ref(&tests));
    assert!(l.lessons.iter().all(|x| x.id != squash && x.id != ci));
    assert!(only(&l, "Run the tests first, only in the API").reaches_runs());
    let why: Vec<(&str, &[Cited])> = l
        .unlearned
        .iter()
        .map(|u| (u.text.as_str(), u.because.as_slice()))
        .collect();
    assert_eq!(
        why,
        [
            ("Prefers squash merges", &[Cited::Said(4)][..]),
            ("Run the tests first", &[Cited::Said(4)][..]),
            ("Acts on CI failures", &[][..]),
        ]
    );
    // What it cites must have been shown, also to drop one.
    let r = run(&mut l, vec![op("unlesson", Some(&tests), "", "", &["S99"])]);
    assert_eq!(r.outcomes[0].result, Err(Refusal::NotFound));
    assert!(l.lessons.iter().any(|x| x.id == tests));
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
fn legacy_lessons_load_with_unknown_origin_and_never_reach_a_writing_run() {
    let old: Lesson = serde_json::from_value(serde_json::json!({
        "id": "a1b2c3", "text": "Prefers small commits", "kind": "habit",
        "createdAtMs": 1, "updatedAtMs": 1
    }))
    .unwrap();
    assert_eq!(old.origin, Origin::Unknown);
    assert!(old.evidence.is_empty());
    assert!(!old.reaches_runs() && !old.may_reach_writing_run());
    // A whole old ledger loads with its lessons, and none reaches a run.
    let ledger: Ledger = serde_json::from_value(serde_json::json!({
        "lessons": [{"id": "a1b2c3", "text": "Prefers small commits", "kind": "habit"}]
    }))
    .unwrap();
    assert_eq!(ledger.lessons.len(), 1);
    assert!(crate::doppel::lessons_section(&ledger).is_empty());
    // Bearing it out with typed words does not make it theirs.
    let mut l = ledger;
    run(
        &mut l,
        vec![op("lesson", Some("a1b2c3"), "", "", &["P1", "P3", "P9"])],
    );
    let grown = only(&l, "Prefers small commits");
    assert_eq!(grown.evidence.len(), 3);
    assert_eq!(grown.origin, Origin::Unknown);
    assert!(!grown.may_reach_writing_run());
}

#[test]
fn lessons_stored_with_states_load_and_a_contradicted_one_is_dropped() {
    let change =
        serde_json::json!({"atMs": 5, "state": "candidate", "text": "x", "evidence": ["P1"]});
    let ledger: Ledger = serde_json::from_value(serde_json::json!({
        "lessons": [
            {"id": "aaaaaa", "text": "Runs everything with bun", "kind": "habit",
             "createdAtMs": 5, "updatedAtMs": 9, "scope": "developer", "state": "confirmed",
             "origin": "developer_typed", "evidence": ["P1", "P2", "S3"],
             "sessions": ["s:a", "d1"], "deliveryOnly": false, "history": [change],
             "keptAtMs": 7, "credit": {"checked": 1, "differed": 0}},
            {"id": "bbbbbb", "text": "Acts on CI", "kind": "values", "state": "candidate",
             "origin": "developer_click", "evidence": ["E4"], "deliveryOnly": true},
            {"id": "cccccc", "text": "Wants tests for the API", "kind": "habit",
             "state": "narrowed", "origin": "developer_typed", "evidence": ["P1"]},
            {"id": "dddddd", "text": "Ignores lint", "kind": "avoids", "state": "contradicted",
             "origin": "developer_click", "evidence": ["E1"], "against": ["S9"]}
        ]
    }))
    .unwrap();
    let ids: Vec<&str> = ledger.lessons.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, ["aaaaaa", "bbbbbb", "cccccc"]);
    let bun = &ledger.lessons[0];
    assert_eq!(
        (bun.origin, bun.evidence.len(), bun.updated_at_ms),
        (Origin::DeveloperTyped, 3, 9)
    );
    assert!(bun.may_reach_writing_run());
    assert!(ledger.lessons.iter().all(Lesson::reaches_runs));
    // Written back without the old fields.
    let json = serde_json::to_string(&ledger.lessons).unwrap();
    for gone in [
        "state",
        "scope",
        "sessions",
        "history",
        "deliveryOnly",
        "against",
    ] {
        assert!(!json.contains(gone), "{gone}: {json}");
    }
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
    let id = lesson.id.clone();
    run(
        &mut l,
        vec![op(
            "lesson",
            Some(&id),
            &format!("Pastes {KEY} only into tests"),
            "",
            &["P7"],
        )],
    );
    assert!(!l.lessons[0].text.contains(KEY));
    assert!(l.unlearned.iter().all(|u| !u.text.contains(KEY)));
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
            op("lesson", Some("abc123"), "x", "", &["P1"]),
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
    assert_eq!(r.rejected, 3);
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
    // So does what was taken back, newest kept.
    for n in 0..MAX_LESSONS {
        run(
            &mut l,
            vec![op("unlesson", Some(&format!("{n:06x}")), "", "", &[])],
        );
    }
    assert!(l.lessons.is_empty());
    assert_eq!(l.unlearned.len(), MAX_LESSONS);
    for n in 0..5 {
        unlearn(
            &mut l,
            Unlearned {
                id: format!("x{n}"),
                ..Unlearned::default()
            },
        );
    }
    assert_eq!(l.unlearned.len(), MAX_LESSONS);
    assert_eq!(l.unlearned.last().unwrap().id, "x4");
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
            "- L{id} [habit] Run the tests first (from P1, P3)\n"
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
    // Two ops, and how to weigh them is said once, in the system prompt.
    assert!(p.contains("- `lesson`: a new lesson, or with `id` one you hold."));
    assert!(p.contains("- `unlesson`: drop a lesson you hold."));
    for old in [
        "confirm",
        "contradict",
        "narrow",
        "at least two",
        "unconfirmed",
    ] {
        assert!(!p.contains(old), "{old}: {p}");
    }
    assert!(p.ends_with("never restate one as a\nlesson.\n"), "{p}");
    for said in [
        "A lesson is something they showed more than once, on different days.",
        "One remark is not a lesson; wait for the second.",
        "When they tell you, in any words, that you have them wrong, drop or rewrite the lesson \
         at once: their answer outranks every count.",
        "Proposing nothing is a complete answer.",
    ] {
        assert!(
            crate::doppel::REFLECT_SYSTEM_PROMPT.contains(said),
            "{said}"
        );
    }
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

fn weekly(l: &Ledger, since: u64) -> Option<WeeklyEntry> {
    let when = |c: Cited| match c {
        Cited::Prompt(seq) => Some(NOW + seq * DAY_MS),
        Cited::Said(seq) => Some(NOW + seq * DAY_MS),
        Cited::Episode(_) => None,
    };
    weekly_entry(l, since, &when, &day_of)
}

#[test]
fn nothing_changed_no_message() {
    let since = NOW + 7 * DAY_MS;
    assert!(weekly(&Ledger::default(), since).is_none());
    // A lesson from before the week, borne out again: nothing new.
    let l = Ledger {
        lessons: vec![Lesson {
            id: "old".into(),
            text: "Old lesson".into(),
            created_at_ms: NOW,
            updated_at_ms: since + DAY_MS,
            evidence: vec![Cited::Prompt(9)],
            ..Lesson::default()
        }],
        ..Ledger::default()
    };
    assert!(weekly(&l, since).is_none());
}

#[test]
fn the_message_lists_what_is_new_and_what_was_dropped_and_why() {
    let since = NOW + 7 * DAY_MS;
    let at = since + DAY_MS;
    let gone = |id: &str, text: &str, because: Vec<Cited>| Unlearned {
        id: id.into(),
        text: text.into(),
        at_ms: at,
        because,
    };
    let l = Ledger {
        lessons: vec![
            Lesson {
                id: "new".into(),
                text: "Runs everything with bun".into(),
                evidence: vec![Cited::Prompt(8), Cited::Prompt(9), Cited::Said(8)],
                created_at_ms: at,
                ..Lesson::default()
            },
            // Rewritten this week: its new sentence is new.
            Lesson {
                id: "rew".into(),
                text: "Wants tests for backend changes".into(),
                evidence: vec![Cited::Prompt(9), Cited::Episode(3)],
                created_at_ms: NOW,
                ..Lesson::default()
            },
            Lesson {
                id: "clk".into(),
                text: "Acts on CI failures".into(),
                evidence: vec![Cited::Episode(3)],
                created_at_ms: at,
                ..Lesson::default()
            },
        ],
        unlearned: vec![
            gone("rew", "Wants tests for every change", vec![Cited::Said(10)]),
            gone("drop", "Ignores frontend refactors", vec![Cited::Said(10)]),
            gone("idle", "Acts on lint warnings", vec![]),
            gone("click", "Turns down refactors", vec![Cited::Episode(4)]),
        ],
        ..Ledger::default()
    };
    let entry = weekly(&l, since).expect("a message");
    assert_eq!(
        entry.text,
        "What I picked up this week:\n\
         - New: Runs everything with bun (from what you typed on day8, day9)\n\
         - New: Wants tests for backend changes (from what you typed and how you handled my \
         reports on day9)\n\
         - New: Acts on CI failures\n\
         - Dropped: Wants tests for every change; you said otherwise on day10\n\
         - Dropped: Ignores frontend refactors; you said otherwise on day10\n\
         - Dropped: Acts on lint warnings; nothing bore it out any more\n\
         - Dropped: Turns down refactors; you did otherwise"
    );
    assert_eq!(
        entry.lesson_ids,
        vec!["new", "rew", "clk", "drop", "idle", "click"]
    );
    assert!(!entry.text.contains('—'));
}
