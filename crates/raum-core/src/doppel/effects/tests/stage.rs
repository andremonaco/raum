//! The owner's decision of 2026-12-16: their own typed words set how much
//! doppel does in a stage of their work ("handle releases"), with a receipt
//! and Undo. The model reading the message only classifies: code takes the
//! stage only when the message's own words name it, never lets requests,
//! reviews or deploys be handled, and makes pasted text wait for a click.

use crate::config::{Level, WorkStage};
use crate::doppel::effects::*;
use crate::doppel::model::{DoppelOp, DoppelOps, MessageScope};
use crate::doppel::situation::Situation;
use crate::doppel::understanding::Understanding;

fn ingest(text: &str, stage: &str, level: &str, pasted: bool) -> IngestResult {
    let situation = Situation::default();
    let watch_ok = |_: &str| true;
    let empty = Understanding::default();
    let f = IngestFacts {
        message_seq: 3,
        scope: MessageScope::Project,
        project_slug: "shop",
        project_name: "shop",
        projects: &[],
        pasted,
        certainty: None,
        answered_card: None,
        answered_outside: false,
        rules: &[],
        watch_ok: &watch_ok,
        situation: &situation,
        offset_min: 0,
        about: None,
        message: text,
        understanding: &empty,
        probes: &[],
    };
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
        &f,
        1,
    )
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
