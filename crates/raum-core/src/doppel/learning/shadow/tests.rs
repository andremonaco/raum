use super::*;
use crate::doppel::model::{DoppelOp, JournalEntry, JournalKind, Lesson, LessonState};
use crate::doppel::origin::Origin;
use crate::doppel::prompt::{Follows, ObserverContext, build_look};
use crate::doppel::{Cited, LessonCredit};

const NOW: u64 = 1_796_000_000_000;

fn lesson(id: &str, state: LessonState, origin: Origin) -> Lesson {
    Lesson {
        id: id.into(),
        text: format!("Never interrupt for {id}"),
        kind: "habit".into(),
        state,
        origin,
        evidence: vec![Cited::Prompt(1), Cited::Prompt(2), Cited::Prompt(3)],
        ..Lesson::default()
    }
}

fn look_prompt(ledger: &Ledger) -> String {
    let journal = [JournalEntry {
        seq: 7,
        kind: JournalKind::Prompt,
        session: "raum-claude-1".into(),
        text: "fix the flaky upload test".into(),
        ..JournalEntry::default()
    }];
    build_look(&ObserverContext {
        project_name: "shop",
        project_root: "/repo",
        ledger,
        sessions: &[],
        journal: &journal,
        urgent_journal: &[],
        git: "",
        max_open: 5,
        can_read_repo: false,
        global_instructions: &[],
        repo_instructions: &[],
        thread: &[],
        may_research: true,
        may_fix: false,
        on_its_own: &[],
        now_ms: NOW,
        playbook: "",
        texts_approved: false,
        selection: None,
        situation: &[],
        understanding: &[],
        cfg: None,
        follows: Follows::default(),
    })
    .prompt
}

fn op(kind: &str) -> DoppelOp {
    DoppelOp {
        op: kind.into(),
        ..DoppelOp::default()
    }
}

fn ops(list: Vec<DoppelOp>) -> DoppelOps {
    DoppelOps {
        ops: list,
        ..DoppelOps::default()
    }
}

#[test]
fn the_shadow_drops_only_the_lessons_section() {
    let ledger = Ledger {
        lessons: vec![
            lesson("a1", LessonState::Confirmed, Origin::DeveloperTyped),
            lesson("b2", LessonState::Candidate, Origin::DeveloperTyped),
            // Never shown, so never credited.
            lesson("c3", LessonState::Contradicted, Origin::DeveloperTyped),
            lesson("d4", LessonState::Confirmed, Origin::Unknown),
        ],
        ..Ledger::default()
    };
    let prompt = look_prompt(&ledger);
    let shadow = shadow_of(&prompt, &ledger).expect("a look that showed lessons");
    assert_eq!(shadow.lessons, ["a1", "b2"]);
    // Exactly what a look over the same ledger without lessons is shown.
    let bare = Ledger {
        lessons: Vec::new(),
        ..ledger.clone()
    };
    assert_eq!(shadow.prompt, look_prompt(&bare));
    assert!(!shadow.prompt.contains("[La1]") && !shadow.prompt.contains("[Lb2]"));
    assert!(shadow.prompt.contains(NO_LESSONS_SECTION));
    // Everything before and after the section is the same, byte for byte.
    let section = lessons_section(&ledger);
    let at = prompt.find(&section).unwrap();
    assert!(shadow.prompt.starts_with(&prompt[..at]));
    assert!(shadow.prompt.ends_with(&prompt[at + section.len()..]));

    // A look that showed no lesson has no shadow.
    assert!(shadow_of(&look_prompt(&bare), &bare).is_none());
    let unshown = Ledger {
        lessons: vec![lesson(
            "c3",
            LessonState::Contradicted,
            Origin::DeveloperTyped,
        )],
        ..Ledger::default()
    };
    assert!(shadow_of(&look_prompt(&unshown), &unshown).is_none());
    // A prompt that does not carry the section once is never guessed at.
    assert!(shadow_of("no lessons here", &ledger).is_none());
    let twice = format!("{prompt}{section}");
    assert!(shadow_of(&twice, &ledger).is_none());
}

#[test]
fn identical_ops_give_no_credit() {
    let mut ledger = Ledger {
        lessons: vec![
            lesson("a1", LessonState::Confirmed, Origin::DeveloperTyped),
            lesson("b2", LessonState::Confirmed, Origin::DeveloperTyped),
        ],
        ..Ledger::default()
    };
    let shown = ["a1".to_string()];
    let card = |title: &str, inputs: &[&str]| DoppelOp {
        title: Some(title.into()),
        inputs: Some(inputs.iter().map(|s| (*s).to_string()).collect()),
        ..op("add")
    };
    let look = ops(vec![
        card("Upload test is flaky", &["j7", "j9"]),
        DoppelOp {
            id: Some("abc123".into()),
            note: Some("the session fixed it".into()),
            ..op("resolve")
        },
    ]);
    // Other words, input order and notes are the same decisions.
    let same = ops(vec![
        DoppelOp {
            id: Some("abc123".into()),
            note: Some("fixed in the session".into()),
            ..op("resolve")
        },
        card("The upload test fails now and then", &["j9", "j7"]),
        DoppelOp {
            note: Some("uploads go through S3".into()),
            ..op("know")
        },
    ]);
    assert_eq!(settle(&mut ledger, &shown, &look, &same, NOW), 1);
    assert_eq!(
        ledger.lessons[0].credit,
        LessonCredit {
            checked: 1,
            differed: 0,
            last_ms: NOW
        }
    );
    // A lesson the look did not show is not touched.
    assert!(ledger.lessons[1].credit.is_zero());

    // Without the lessons it escalated: the decision changed.
    let escalated = ops(vec![
        card("Upload test is flaky", &["j7", "j9"]),
        DoppelOp {
            id: Some("abc123".into()),
            ..op("resolve")
        },
        DoppelOp {
            id: Some("abc123".into()),
            mode: Some("research".into()),
            ..op("escalate")
        },
    ]);
    settle(&mut ledger, &shown, &look, &escalated, NOW + 1);
    assert_eq!(
        ledger.lessons[0].credit,
        LessonCredit {
            checked: 2,
            differed: 1,
            last_ms: NOW + 1
        }
    );
    // A card for other inputs, or the same card asking for a fix, differs.
    for other in [
        ops(vec![
            card("Upload test is flaky", &["j7"]),
            look.ops[1].clone(),
        ]),
        ops(vec![
            DoppelOp {
                mode: Some("fix".into()),
                ..card("Upload test is flaky", &["j7", "j9"])
            },
            look.ops[1].clone(),
        ]),
    ] {
        assert_ne!(decisions(&look), decisions(&other));
    }
    // Without inputs or sources, a card is its title, case and spacing aside.
    assert_eq!(
        decisions(&ops(vec![DoppelOp {
            title: Some("Disk almost full".into()),
            ..op("add")
        }])),
        decisions(&ops(vec![DoppelOp {
            title: Some("disk almost  FULL".into()),
            ..op("add")
        }]))
    );
    // A lesson forgotten meanwhile is skipped.
    assert_eq!(credit(&mut ledger, &["gone".to_string()], true, NOW), 0);
}

#[test]
fn at_most_one_shadow_a_week_at_full_pace() {
    let mut ledger = Ledger::default();
    for pace in [Pace::Saving, Pace::Low, Pace::Spent] {
        assert!(!shadow_due(&ledger, pace, NOW));
        assert!(!begin_shadow(&mut ledger, pace, NOW));
    }
    assert_eq!(ledger.last_shadow_ms, 0);
    assert!(begin_shadow(&mut ledger, Pace::Full, NOW));
    assert_eq!(ledger.last_shadow_ms, NOW);
    // The same week: none, at any pace.
    assert!(!begin_shadow(&mut ledger, Pace::Full, NOW + 1));
    assert!(!begin_shadow(
        &mut ledger,
        Pace::Full,
        NOW + SHADOW_GAP_MS - 1
    ));
    // A week later: one again, at full pace only.
    assert!(!begin_shadow(
        &mut ledger,
        Pace::Saving,
        NOW + SHADOW_GAP_MS
    ));
    assert!(begin_shadow(&mut ledger, Pace::Full, NOW + SHADOW_GAP_MS));
    assert_eq!(ledger.last_shadow_ms, NOW + SHADOW_GAP_MS);
}
