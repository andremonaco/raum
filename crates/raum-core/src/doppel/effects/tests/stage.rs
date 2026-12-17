//! The owner's decision of 2026-12-16: their own typed words set how much
//! doppel does in a stage of their work ("handle releases"), with a receipt
//! and Undo. The model reading the message only classifies: code takes the
//! stage only when the message's own words name it, never lets requests,
//! reviews or deploys be handled, and makes pasted text wait for a click.
//!
//! A higher level is set at once only on a direct order in the message's
//! own words for that stage and level, in the scope it was sent to
//! (`ingest::stage_words`): a question, a negation, a one-off request, a
//! hedge, quoted words or a reply about one card or duty never raise a
//! stage, whatever the model proposed.

use crate::config::{Level, WorkStage};
use crate::doppel::effects::ingest::{
    StageWords, for_once, said_not_to, say_it_for_all, say_it_in_the_project, stage_words,
};
use crate::doppel::effects::*;
use crate::doppel::model::{DoppelItem, DoppelOp, DoppelOps, MessageScope, ReplyCertainty};
use crate::doppel::situation::Situation;
use crate::doppel::understanding::Understanding;

/// What code knows about the message besides its text.
#[derive(Default)]
struct Said<'a> {
    all: bool,
    pasted: bool,
    answered_outside: bool,
    certainty: Option<ReplyCertainty>,
    answered_card: Option<&'a DoppelItem>,
    about: Option<&'a str>,
}

fn projects() -> Vec<ProjectRef> {
    [("shop", "shop"), ("blog", "Blog")]
        .map(|(slug, name)| ProjectRef {
            slug: slug.into(),
            name: name.into(),
        })
        .to_vec()
}

/// Run `f` with the facts of message `text`.
fn with_facts<T>(text: &str, said: &Said<'_>, f: impl FnOnce(&IngestFacts<'_>) -> T) -> T {
    let situation = Situation::default();
    let watch_ok = |_: &str| true;
    let empty = Understanding::default();
    let projects = projects();
    let facts = IngestFacts {
        message_seq: 3,
        scope: if said.all {
            MessageScope::All
        } else {
            MessageScope::Project
        },
        project_slug: "shop",
        project_name: "shop",
        projects: &projects,
        pasted: said.pasted,
        certainty: said.certainty,
        answered_card: said.answered_card,
        answered_outside: said.answered_outside,
        rules: &[],
        watch_ok: &watch_ok,
        situation: &situation,
        offset_min: 0,
        about: said.about.map(str::to_string),
        message: text,
        understanding: &empty,
        probes: &[],
    };
    f(&facts)
}

fn ingest_as(text: &str, stage: &str, level: &str, said: &Said<'_>) -> IngestResult {
    with_facts(text, said, |f| {
        effects_from_ingest(
            &DoppelOps {
                ops: vec![DoppelOp {
                    op: "stage".into(),
                    mode: Some(stage.into()),
                    kind: Some(level.into()),
                    ..DoppelOp::default()
                }],
                ..DoppelOps::default()
            },
            f,
            1,
        )
    })
}

fn ingest(text: &str, stage: &str, level: &str, pasted: bool) -> IngestResult {
    ingest_as(
        text,
        stage,
        level,
        &Said {
            pasted,
            ..Said::default()
        },
    )
}

fn words(text: &str, stage: WorkStage, level: Level) -> StageWords {
    with_facts(text, &Said::default(), |f| stage_words(f, stage, level))
}

/// The one effect of `r`, and the line doppel posts for it: its receipt,
/// or its question when it waits.
fn posted(r: &IngestResult) -> (EffectState, String) {
    assert_eq!(r.effects.len(), 1, "{r:?}");
    let e = &r.effects[0];
    let line = if e.state == EffectState::Awaiting {
        question_text(e, "shop", |_| None, 0)
    } else {
        receipt_lines(&r.effects, "shop", |_| None, 0).join("\n")
    };
    (e.state, line)
}

#[test]
fn a_stage_the_message_names_is_set() {
    let r = ingest("handle releases from now on", "release", "handle", false);
    assert_eq!(r.effects.len(), 1, "{r:?}");
    assert_eq!(r.effects[0].state, EffectState::Applied);
    assert_eq!(
        r.effects[0].effect,
        Effect::Stage {
            stage: WorkStage::Release,
            level: Level::Handle,
            scope: MessageScope::Project,
        }
    );
}

#[test]
fn a_stage_the_message_does_not_name_is_refused() {
    // The model read "deploys" into a message about something else.
    let r = ingest("handle it all, I'm off", "deploy", "prepare", false);
    assert_eq!(r.effects[0].state, EffectState::Refused);
    assert_eq!(
        r.effects[0].note.as_deref(),
        Some(stage_not_named(WorkStage::Deploy).as_str())
    );
}

#[test]
fn requests_reviews_and_deploys_are_never_handled() {
    for (text, stage) in [
        ("handle the issues", "plan"),
        ("handle reviews for me", "review"),
        ("handle deploys", "deploy"),
    ] {
        let r = ingest(text, stage, "handle", false);
        assert_eq!(r.effects[0].state, EffectState::Refused, "{text}");
        assert!(
            r.effects[0]
                .note
                .as_deref()
                .unwrap()
                .contains("at most I get them ready")
        );
    }
}

#[test]
fn merging_is_set_only_where_a_merge_lands_code() {
    let r = ingest(
        "merge the dependency updates yourself",
        "maintain",
        "merge",
        false,
    );
    assert_eq!(r.effects[0].state, EffectState::Applied, "{r:?}");
    for (text, stage) in [
        ("merge the releases too", "release"),
        ("merge fixes for production errors", "operate"),
    ] {
        let r = ingest(text, stage, "merge", false);
        assert_eq!(r.effects[0].state, EffectState::Refused, "{text}");
        assert_eq!(
            r.effects[0].note.as_deref(),
            Some(never_merged(WorkStage::parse(stage).unwrap()).as_str())
        );
    }
    // Merging is above handling: never for requests, reviews or deploys.
    let r = ingest("merge reviews", "review", "merge", false);
    assert!(
        r.effects[0]
            .note
            .as_deref()
            .unwrap()
            .contains("at most I get them ready")
    );
}

#[test]
fn pasted_text_waits_for_a_click() {
    let r = ingest("handle releases", "release", "handle", true);
    assert_eq!(r.effects[0].state, EffectState::Awaiting);
    assert!(r.effects[0].asked);
}

#[test]
fn an_unknown_stage_or_level_is_answered_not_guessed() {
    for (stage, level) in [("shipping", "handle"), ("release", "always")] {
        let r = ingest("handle releases", stage, level, false);
        assert!(r.effects.is_empty(), "{r:?}");
        assert!(r.wants_reply);
    }
}

#[test]
fn stage_words_match_whole_words() {
    assert!(WorkStage::Review.named_in("Review my PRs"));
    assert!(WorkStage::Operate.named_in("watch prod for me"));
    assert!(!WorkStage::Operate.named_in("the product page"));
    assert!(!WorkStage::Review.named_in("prepare it"));
    assert!(WorkStage::Maintain.named_in("handle the Dependabot updates"));
    assert!(WorkStage::Test.named_in("fix failing tests"));
    assert!(WorkStage::Release.named_in("cut the releases"));
    assert!(!WorkStage::Release.named_in("relax"));
}

/// A question gets its answer in words; no stage changes, whatever level
/// the model read into it, and nothing waits for a click.
#[test]
fn a_question_changes_no_stage() {
    for (text, stage, level) in [
        ("Do you handle releases?", "release", "handle"),
        ("do you handle releases", "release", "handle"),
        ("What do you merge in maintenance?", "maintain", "merge"),
        ("Releases — do you handle them?", "release", "handle"),
        (
            "are you merging dependency updates now",
            "maintain",
            "merge",
        ),
        ("Do you only tell me about deploys?", "deploy", "tell"),
        ("@all do you handle the tests?", "test", "handle"),
    ] {
        let r = ingest(text, stage, level, false);
        assert!(r.effects.is_empty(), "{text}: {r:?}");
        assert!(r.wants_reply, "{text}");
    }
}

/// "Could you …?" may mean it, but asks: the exact change waits.
#[test]
fn a_request_put_as_a_question_waits_for_a_click() {
    for text in [
        "Could you handle releases from now on?",
        "can you handle releases",
        "handle releases, ok?",
    ] {
        let (state, line) = posted(&ingest(text, "release", "handle", false));
        assert_eq!(state, EffectState::Awaiting, "{text}");
        assert_eq!(
            line,
            "Handle releases in shop up to the pull request, and leave the merge to you?"
        );
    }
}

#[test]
fn a_negation_never_raises_a_stage() {
    for (text, stage, level) in [
        ("don't merge updates", "maintain", "merge"),
        ("never handle releases", "release", "handle"),
        ("stop handling the tests", "test", "handle"),
        (
            "I don't want you to merge dependency updates",
            "maintain",
            "merge",
        ),
        ("never merge or handle releases", "release", "handle"),
        ("do not get releases ready", "release", "prepare"),
        ("don't just tell me about the tests", "test", "tell"),
    ] {
        let stage_of = WorkStage::parse(stage).unwrap();
        let (state, line) = posted(&ingest(text, stage, level, false));
        assert_eq!(state, EffectState::Refused, "{text}");
        assert_eq!(line, said_not_to(stage_of), "{text}");
    }
    // A level the words do not order, read into a negation: asked, never
    // applied (it may be a lowering, or a raise).
    let r = ingest("don't merge updates", "maintain", "handle", false);
    assert_eq!(r.effects[0].state, EffectState::Awaiting);
    // What follows "but", or a new clause, is an order of its own.
    for text in [
        "don't merge them, just handle dependency updates",
        "don't merge them but handle dependency updates",
    ] {
        let r = ingest(text, "maintain", "handle", false);
        assert_eq!(r.effects[0].state, EffectState::Applied, "{text}");
    }
}

#[test]
fn a_one_off_request_never_raises_a_stage() {
    for (text, stage, level) in [
        ("fix this failing test once", "test", "handle"),
        ("handle the tests once", "test", "handle"),
        ("handle this release", "release", "handle"),
        ("handle release 0.3.0", "release", "handle"),
        ("merge the dependency update #52", "maintain", "merge"),
        ("handle releases this time", "release", "handle"),
        ("handle releases right now", "release", "handle"),
        ("merge these dependency updates", "maintain", "merge"),
        ("handle the tests today", "test", "handle"),
    ] {
        let stage_of = WorkStage::parse(stage).unwrap();
        let (state, line) = posted(&ingest(text, stage, level, false));
        assert_eq!(state, EffectState::Refused, "{text}");
        assert_eq!(line, for_once(stage_of), "{text}");
    }
    // "once" that starts a clause about when, "from today on" and a
    // project's own releases are standing orders.
    for (text, stage, level) in [
        (
            "merge dependency updates once their checks pass",
            "maintain",
            "merge",
        ),
        ("handle releases from today on", "release", "handle"),
        ("handle this project's releases", "release", "handle"),
    ] {
        let r = ingest(text, stage, level, false);
        assert_eq!(r.effects[0].state, EffectState::Applied, "{text}: {r:?}");
    }
}

/// The level must be the one the words order for that stage: the model
/// reading another into them only asks.
#[test]
fn the_words_must_order_that_level_for_that_stage() {
    for (text, stage, level, state) in [
        ("handle releases", "release", "handle", EffectState::Applied),
        ("handle the tests", "test", "merge", EffectState::Awaiting),
        (
            "get releases ready",
            "release",
            "prepare",
            EffectState::Applied,
        ),
        (
            "get releases ready",
            "release",
            "handle",
            EffectState::Awaiting,
        ),
        (
            "handle tests and get releases ready",
            "release",
            "prepare",
            EffectState::Applied,
        ),
        (
            "handle tests and get releases ready",
            "release",
            "handle",
            EffectState::Awaiting,
        ),
        (
            "handle tests and get releases ready",
            "test",
            "handle",
            EffectState::Applied,
        ),
        (
            "merge dependency updates and handle releases",
            "maintain",
            "merge",
            EffectState::Applied,
        ),
        (
            "merge dependency updates and handle releases",
            "release",
            "handle",
            EffectState::Applied,
        ),
        (
            "take care of releases for me",
            "release",
            "handle",
            EffectState::Applied,
        ),
        // Named, but no level verb directs it.
        (
            "releases are a pain",
            "release",
            "handle",
            EffectState::Awaiting,
        ),
        // Hedged, or someone else's words.
        (
            "maybe handle releases",
            "release",
            "handle",
            EffectState::Awaiting,
        ),
        (
            "I think you should handle releases",
            "release",
            "handle",
            EffectState::Awaiting,
        ),
        (
            "my lead said \"handle releases\"",
            "release",
            "handle",
            EffectState::Awaiting,
        ),
    ] {
        let r = ingest(text, stage, level, false);
        assert_eq!(r.effects.len(), 1, "{text}: {r:?}");
        assert_eq!(r.effects[0].state, state, "{text} → {stage} {level}");
        assert_eq!(r.effects[0].asked, state == EffectState::Awaiting);
    }
}

/// Telling only ever lowers: as the model read it, unless the words say
/// not to or ask.
#[test]
fn telling_only_applies_as_read() {
    for text in ["only tell me about deploys", "stop handling deploys"] {
        let r = ingest(text, "deploy", "tell", false);
        assert_eq!(r.effects[0].state, EffectState::Applied, "{text}");
    }
    assert_eq!(
        words("only tell me about deploys", WorkStage::Deploy, Level::Tell),
        StageWords::Ordered
    );
    assert_eq!(
        words("stop handling deploys", WorkStage::Deploy, Level::Tell),
        StageWords::Unclear
    );
}

/// Only `@all` changes every project, and under it the words may not
/// name one.
#[test]
fn the_words_must_match_the_scope_the_message_was_sent_to() {
    for text in [
        "handle releases everywhere",
        "handle releases in all projects",
        "handle releases for every project",
        "handle releases for @all",
    ] {
        let (state, line) = posted(&ingest(text, "release", "handle", false));
        assert_eq!(state, EffectState::Refused, "{text}");
        assert_eq!(line, say_it_for_all(WorkStage::Release), "{text}");
    }
    let all = Said {
        all: true,
        ..Said::default()
    };
    for text in [
        "@all handle releases in Shop",
        "@all handle releases for blog",
        "@all handle releases @blog",
    ] {
        let (state, line) = posted(&ingest_as(text, "release", "handle", &all));
        assert_eq!(state, EffectState::Refused, "{text}");
        assert_eq!(line, say_it_in_the_project(WorkStage::Release), "{text}");
    }
    let r = ingest_as("@all handle releases", "release", "handle", &all);
    assert_eq!(r.effects[0].state, EffectState::Applied);
    assert_eq!(
        r.effects[0].effect,
        Effect::Stage {
            stage: WorkStage::Release,
            level: Level::Handle,
            scope: MessageScope::All,
        }
    );
    // A leading @project only picks the project.
    let r = ingest("@shop handle releases", "release", "handle", false);
    assert_eq!(r.effects[0].state, EffectState::Applied);
}

#[test]
fn a_reply_raises_a_stage_only_when_it_is_about_no_one_card_or_duty() {
    let card = DoppelItem {
        id: "c1".into(),
        title: "Cut 0.3.0".into(),
        ..DoppelItem::default()
    };
    let explicit = Some(ReplyCertainty::Explicit);
    // To text written outside the team: the existing rule, it waits.
    let outside = Said {
        answered_outside: true,
        certainty: explicit,
        ..Said::default()
    };
    // About one card or duty: the words may be meant for it alone.
    let on_card = Said {
        certainty: explicit,
        answered_card: Some(&card),
        ..Said::default()
    };
    let on_duty = Said {
        certainty: explicit,
        about: Some("release:0.3.0"),
        ..Said::default()
    };
    for said in [&outside, &on_card, &on_duty] {
        let r = ingest_as("handle releases from now on", "release", "handle", said);
        assert_eq!(r.effects[0].state, EffectState::Awaiting, "{r:?}");
        assert!(r.effects[0].asked);
    }
    // Telling only, on a card or duty, still applies.
    let r = ingest_as("only tell me about releases", "release", "tell", &on_duty);
    assert_eq!(r.effects[0].state, EffectState::Applied);
    // An order answering one of doppel's own lines about nothing in
    // particular is the developer's own.
    let plain = Said {
        certainty: explicit,
        ..Said::default()
    };
    let r = ingest_as("handle releases from now on", "release", "handle", &plain);
    assert_eq!(r.effects[0].state, EffectState::Applied);
    // "yes" names no stage, whatever the model read into it.
    let (state, line) = posted(&ingest_as("yes", "release", "handle", &on_duty));
    assert_eq!(state, EffectState::Refused);
    assert_eq!(line, stage_not_named(WorkStage::Release));
}

#[test]
fn the_grammar_reads_the_message_alone() {
    use StageWords as W;
    for (text, stage, level, read) in [
        (
            "handle releases",
            WorkStage::Release,
            Level::Handle,
            W::Ordered,
        ),
        (
            "Do you handle releases?",
            WorkStage::Release,
            Level::Handle,
            W::Asked,
        ),
        (
            "don't merge updates",
            WorkStage::Maintain,
            Level::Merge,
            W::Negated,
        ),
        (
            "fix this failing test once",
            WorkStage::Test,
            Level::Handle,
            W::OneOff,
        ),
        (
            "handle releases everywhere",
            WorkStage::Release,
            Level::Handle,
            W::Everywhere,
        ),
        (
            "could you handle releases",
            WorkStage::Release,
            Level::Handle,
            W::Unclear,
        ),
        (
            "handle releases",
            WorkStage::Release,
            Level::Merge,
            W::Unclear,
        ),
        (
            "get them ready: the releases",
            WorkStage::Release,
            Level::Prepare,
            W::Unclear,
        ),
        (
            "keep the changelog ready",
            WorkStage::Release,
            Level::Prepare,
            W::Ordered,
        ),
    ] {
        assert_eq!(words(text, stage, level), read, "{text}");
    }
}
