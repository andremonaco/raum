//! Reply detail (enable-proactive-doppel, task 4.7).

use super::*;
use crate::doppel::model::{JournalKind, MessageScope};

const NOW: u64 = 1_796_000_000_000;

fn msg(seq: u64, at_ms: u64, text: &str) -> ThreadMessage {
    ThreadMessage {
        seq,
        at_ms,
        role: ThreadRole::User,
        text: text.into(),
        ..ThreadMessage::default()
    }
}

fn prompt(seq: u64, at_ms: u64, text: &str, author: PromptAuthor) -> JournalEntry {
    JournalEntry {
        seq,
        at_ms,
        kind: JournalKind::Prompt,
        session: "s1".into(),
        text: text.into(),
        author: Some(author),
        ..JournalEntry::default()
    }
}

fn req(seq: u64, at_ms: u64, detail: ReplyDetail) -> ReplyRequest {
    ReplyRequest {
        cited: Cited::Said(seq),
        at_ms,
        detail,
    }
}

#[test]
fn the_grammar_reads_only_plain_remarks_about_replies() {
    use ReplyDetail::{Concise, Detailed};
    for (text, want) in [
        ("Keep your replies short", Some(Concise)),
        ("your answers are too long", Some(Concise)),
        ("Be brief.", Some(Concise)),
        ("tl;dr please", Some(Concise)),
        ("shorter messages please", Some(Concise)),
        ("The diagnosis was too short", Some(Detailed)),
        ("more detail in your reports", Some(Detailed)),
        ("Please go into more detail", Some(Detailed)),
        ("I want detailed answers", Some(Detailed)),
        ("elaborate in your replies", Some(Detailed)),
    ] {
        assert_eq!(reply_detail_in(text), want, "{text}");
    }
    let long = format!("keep replies short {}", "x".repeat(200));
    for text in [
        "",
        // A question is not a remark.
        "can you keep replies short?",
        // Negated: code does not guess which way.
        "don't keep replies short",
        "your answers are not too long",
        // Nothing about replies.
        "make the function shorter",
        "short-circuit the loop",
        "the test is too long",
        // Both ways at once.
        "short answers but more detail in reports",
        // Not a short remark of its own.
        long.as_str(),
        // Pasted.
        "```\nkeep replies short\n```",
    ] {
        assert_eq!(reply_detail_in(text), None, "{text}");
    }
}

#[test]
fn requests_come_from_project_messages_and_typed_prompts_while_sessions_are_watched() {
    let mut all = msg(2, NOW + 2, "keep replies short");
    all.scope = MessageScope::All;
    let mut doppel = msg(3, NOW + 3, "keep replies short");
    doppel.role = ThreadRole::Doppel;
    let said = vec![
        msg(1, NOW + 1, "keep replies short"),
        all,
        doppel,
        msg(4, NOW + 4, "fix the build"),
    ];
    let prompts = vec![
        prompt(
            10,
            NOW + 5,
            "be more detailed in your answers",
            PromptAuthor::Typed,
        ),
        prompt(11, NOW + 6, "keep replies short", PromptAuthor::Unknown),
        // Typed into a session that worked on outside text: not theirs alone.
        JournalEntry {
            outside: true,
            ..prompt(12, NOW + 7, "keep replies short", PromptAuthor::Typed)
        },
    ];
    let on = reply_requests(&said, &prompts, true);
    assert_eq!(
        on,
        vec![
            req(1, NOW + 1, ReplyDetail::Concise),
            ReplyRequest {
                cited: Cited::Prompt(10),
                at_ms: NOW + 5,
                detail: ReplyDetail::Detailed,
            },
        ]
    );
    // With the sessions watch muted, prompts are not read at all.
    let off = reply_requests(&said, &prompts, false);
    assert_eq!(off, vec![req(1, NOW + 1, ReplyDetail::Concise)]);
}

#[test]
fn one_remark_is_not_a_habit_two_in_a_row_are() {
    use ReplyDetail::Concise;
    assert_eq!(local_reply(&[], 0, None), None);
    assert_eq!(local_reply(&[req(1, NOW, Concise)], 0, None), None);
    let habit = local_reply(&[req(1, NOW, Concise), req(2, NOW + 1, Concise)], 0, None).unwrap();
    assert_eq!(habit.detail, Concise);
    assert_eq!(habit.kind, LocalKind::Habit);
    assert_eq!(habit.evidence, vec![Cited::Said(1), Cited::Said(2)]);
    assert_eq!(habit.at_ms, NOW + 1);
    // Order of the input does not matter.
    let shuffled = local_reply(&[req(2, NOW + 1, Concise), req(1, NOW, Concise)], 0, None).unwrap();
    assert_eq!(shuffled, habit);
}

#[test]
fn a_correction_wins_at_once() {
    use ReplyDetail::{Concise, Detailed};
    let reqs = [
        req(1, NOW, Concise),
        req(2, NOW + 1, Concise),
        req(3, NOW + 2, Detailed),
    ];
    let local = local_reply(&reqs, 0, None).unwrap();
    assert_eq!(local.detail, Detailed);
    assert_eq!(local.kind, LocalKind::Correction);
    assert_eq!(local.evidence, vec![Cited::Said(3)]);
    // Against the owner's choice for every project, one remark corrects it
    // in this project.
    let against_shared = local_reply(&[req(1, NOW, Detailed)], 0, Some(Concise)).unwrap();
    assert_eq!(against_shared.kind, LocalKind::Correction);
    assert_eq!(against_shared.detail, Detailed);
    // One remark the same way as what applies changes nothing.
    assert_eq!(local_reply(&[req(1, NOW, Concise)], 0, Some(Concise)), None);
}

#[test]
fn forgotten_remarks_never_count_again() {
    use ReplyDetail::Concise;
    let reqs = [req(1, NOW, Concise), req(2, NOW + 1, Concise)];
    assert!(local_reply(&reqs, 0, None).is_some());
    assert_eq!(local_reply(&reqs, NOW + 1, None), None);
    // A remark after forgetting starts over.
    let more = [
        req(1, NOW, Concise),
        req(2, NOW + 1, Concise),
        req(3, NOW + 5, Concise),
    ];
    assert_eq!(local_reply(&more, NOW + 1, None), None);
}

#[test]
fn a_project_choice_beats_its_habit_and_the_shared_choice() {
    use ReplyDetail::{Concise, Detailed};
    let habit = LocalReply {
        detail: Concise,
        kind: LocalKind::Habit,
        evidence: vec![Cited::Said(1), Cited::Said(2)],
        at_ms: NOW,
    };
    let chosen = ReplyChoice {
        project: Some(Detailed),
        forgotten_before_ms: 0,
    };
    assert_eq!(
        effective_reply(&chosen, Some(&habit), Some(Concise)),
        Some((Detailed, ReplySource::Project))
    );
    let none = ReplyChoice::default();
    assert_eq!(
        effective_reply(&none, Some(&habit), Some(Detailed)),
        Some((Concise, ReplySource::Habit))
    );
    assert_eq!(
        effective_reply(&none, None, Some(Detailed)),
        Some((Detailed, ReplySource::Shared))
    );
    assert_eq!(effective_reply(&none, None, None), None);
}

#[test]
fn only_a_habit_is_offered_for_every_project_and_only_as_the_choice() {
    use ReplyDetail::{Concise, Detailed};
    let habit = LocalReply {
        detail: Concise,
        kind: LocalKind::Habit,
        evidence: vec![Cited::Said(1), Cited::Said(2)],
        at_ms: NOW,
    };
    assert_eq!(share_suggestion(Some(&habit), None), Some(Concise));
    assert_eq!(
        share_suggestion(Some(&habit), Some(Detailed)),
        Some(Concise)
    );
    assert_eq!(share_suggestion(Some(&habit), Some(Concise)), None);
    let correction = LocalReply {
        kind: LocalKind::Correction,
        ..habit
    };
    assert_eq!(share_suggestion(Some(&correction), None), None);
    assert_eq!(share_suggestion(None, None), None);
}

#[test]
fn the_directive_is_fixed_text_that_names_no_project() {
    for d in [ReplyDetail::Concise, ReplyDetail::Detailed] {
        assert_eq!(ReplyDetail::parse(d.as_str()), Some(d));
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(json, format!("\"{}\"", d.as_str()));
        // It changes how a reply reads, never what waits for the owner.
        assert!(
            d.directive()
                .starts_with("Reply detail, as the owner chose")
        );
    }
    assert!(
        ReplyDetail::Concise
            .directive()
            .contains("never a question")
    );
    assert_eq!(ReplyDetail::parse("verbose"), None);
    // What a project stores is the choice and a watermark, nothing else.
    let stored = serde_json::to_value(ReplyChoice {
        project: Some(ReplyDetail::Concise),
        forgotten_before_ms: 5,
    })
    .unwrap();
    assert_eq!(
        stored,
        serde_json::json!({"project": "concise", "forgottenBeforeMs": 5})
    );
}
