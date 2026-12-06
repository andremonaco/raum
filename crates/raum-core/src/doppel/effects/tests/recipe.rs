//! Plan 50, P5.11: declining release steps from the chat, over plan 25's
//! `recipe::decline`; its receipt, its question while the steps were
//! approved, and Undo. No chat effect approves a recipe.

use crate::doppel::chat_prompt::INGEST_OPS;
use crate::doppel::effects::*;
use crate::doppel::model::{DoppelOp, DoppelOps, Ledger, MessageScope, ThreadMessage, ThreadRole};
use crate::doppel::situation::Situation;
use crate::doppel::understanding::Understanding;
use crate::doppel::understanding::recipe::{
    Recipe, RecipeStatus, ReleaseObservation, TagRelease, TagRun, answer, keep, propose_recipe,
};
use crate::usage::time::parse_rfc3339_ms;

const SEQ: u64 = 9;
const MIN: u64 = 60 * 1000;

/// Friday, 2026-12-04, noon UTC.
fn now() -> u64 {
    u64::try_from(parse_rfc3339_ms("2026-12-04T12:00:00Z").unwrap()).unwrap()
}

fn ingest_as(ops: Vec<DoppelOp>, l: &Ledger, scope: MessageScope) -> IngestResult {
    let situation = Situation::default();
    let watch_ok = |_: &str| false;
    let empty = Understanding::default();
    let f = IngestFacts {
        message_seq: SEQ,
        scope,
        project_name: "shop",
        pasted: false,
        certainty: None,
        answered_card: None,
        answered_outside: false,
        rules: &[],
        watch_ok: &watch_ok,
        situation: &situation,
        offset_min: 0,
        about: None,
        message: "don't check releases that way",
        understanding: if scope == MessageScope::All {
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

fn ingest(ops: Vec<DoppelOp>, l: &Ledger) -> IngestResult {
    ingest_as(ops, l, MessageScope::Project)
}

fn decline_op(id: &str) -> DoppelOp {
    DoppelOp {
        op: "decline_recipe".into(),
        id: Some(id.into()),
        ..DoppelOp::default()
    }
}

fn apply_to(e: &mut MessageEffect, l: &mut Ledger, clicked: bool) {
    let m = ThreadMessage {
        seq: SEQ,
        at_ms: now() - 1_000,
        role: ThreadRole::User,
        text: "don't check releases that way".into(),
        ..ThreadMessage::default()
    };
    let ctx = ApplyCtx {
        message: &m,
        clicked,
        offset_min: 0,
    };
    apply(e, l, &ctx, now());
}

fn line(e: &MessageEffect) -> String {
    receipt_lines(std::slice::from_ref(e), "shop", |_| None, 0).join("\n")
}

/// A ready project with the v1.2.0 steps proposed (`approved`: and allowed
/// by the owner's click).
fn with_recipe(approved: bool) -> (Ledger, String) {
    let mut l = Ledger::default();
    l.understanding.overview.shown_ms = now() - 10 * 24 * 60 * MIN;
    let start = now() - 120 * MIN;
    let obs = ReleaseObservation {
        tag: "v1.2.0".into(),
        release: Some(TagRelease {
            published_ms: start + 32 * MIN,
            draft: false,
            prerelease: false,
            assets: 4,
        }),
        runs: vec![TagRun {
            workflow: "Release".into(),
            status: "completed".into(),
            conclusion: "success".into(),
            head_sha: "abc".into(),
            number: 812,
            created_ms: start,
            updated_ms: start + 14 * MIN,
        }],
    };
    let recipe = propose_recipe(&obs, &l.understanding.recipes, now() - 60 * MIN).unwrap();
    let id = recipe.id.clone();
    keep(&mut l.understanding, recipe);
    if approved {
        answer(&mut l.understanding, &id, true, now() - 30 * MIN).unwrap();
    }
    (l, id)
}

fn status(l: &Ledger) -> RecipeStatus {
    l.understanding.recipes[0].status
}

#[test]
fn declining_proposed_steps_applies_at_once_and_approved_ones_ask() {
    // Proposed: it answers the open question, at once.
    let (mut l, id) = with_recipe(false);
    let r = ingest(vec![decline_op(&id)], &l);
    assert_eq!(r.effects.len(), 1);
    let mut e = r.effects[0].clone();
    assert_eq!(e.state, EffectState::Applied, "no click needed");
    assert_eq!(
        e.effect,
        Effect::DeclineRecipe {
            recipe_id: id.clone(),
            learned_from: "v1.2.0".into(),
            approved: false,
        }
    );
    apply_to(&mut e, &mut l, false);
    assert_eq!(e.state, EffectState::Applied);
    assert_eq!(status(&l), RecipeStatus::Declined);
    assert!(
        l.understanding.proposed_recipe().is_none(),
        "the question is gone"
    );
    assert_eq!(
        line(&e),
        "I will not check releases against the steps from v1.2.0."
    );

    // Approved: it asks once first.
    let (mut l, id) = with_recipe(true);
    let r = ingest(vec![decline_op(&id)], &l);
    let mut e = r.effects[0].clone();
    assert_eq!(e.state, EffectState::Awaiting);
    assert_eq!(
        question_text(&e, "shop", |_| None, 0),
        "Stop checking releases against the steps you approved from v1.2.0?"
    );
    let labels: Vec<String> = choices(&e, "shop").into_iter().map(|c| c.label).collect();
    assert_eq!(labels, ["Stop", "Keep checking"]);
    assert_eq!(
        status(&l),
        RecipeStatus::Approved,
        "nothing before the click"
    );
    apply_to(&mut e, &mut l, true);
    assert_eq!(e.state, EffectState::Applied, "{e:?}");
    assert_eq!(status(&l), RecipeStatus::Declined);
    assert!(l.understanding.approved_recipe().is_none());

    // Declined between the reading and the commit.
    let (mut l, id) = with_recipe(false);
    let mut e = ingest(vec![decline_op(&id)], &l).effects[0].clone();
    answer(&mut l.understanding, &id, false, now()).unwrap();
    apply_to(&mut e, &mut l, false);
    assert_eq!(e.state, EffectState::Refused);
    assert_eq!(
        line(&e),
        "Those release steps changed since; nothing was declined."
    );
}

#[test]
fn undo_brings_back_the_steps_as_they_were() {
    // A proposed recipe comes back proposed.
    let (mut l, id) = with_recipe(false);
    let proposed = l.understanding.recipes[0].clone();
    let mut e = ingest(vec![decline_op(&id)], &l).effects[0].clone();
    apply_to(&mut e, &mut l, false);
    assert_eq!(
        view(&e, "shop", |_| None, 0).undo_label.as_deref(),
        Some("Undo: bring back the release steps from v1.2.0")
    );
    undo(&mut e, &mut l, now()).unwrap();
    assert_eq!(e.state, EffectState::Undone);
    assert_eq!(l.understanding.recipes[0], proposed);
    assert_eq!(status(&l), RecipeStatus::Proposed);

    // An approved one comes back approved, with the time of the click.
    let (mut l, id) = with_recipe(true);
    let approved = l.understanding.recipes[0].clone();
    let mut e = ingest(vec![decline_op(&id)], &l).effects[0].clone();
    apply_to(&mut e, &mut l, true);
    let again = e.clone();
    undo(&mut e, &mut l, now()).unwrap();
    assert_eq!(l.understanding.recipes[0], approved);
    assert_eq!(l.understanding.recipes[0].approved_ms, now() - 30 * MIN);

    // Once the recipe changed, Undo is refused.
    let mut e = again;
    let mut changed = l.understanding.recipes[0].clone();
    changed.status = RecipeStatus::Declined;
    changed.declined_ms = now() + 1;
    l.understanding.recipes[0] = changed;
    assert_eq!(undo(&mut e, &mut l, now()), Err(UNDO_CHANGED.to_string()));
}

#[test]
fn no_chat_effect_approves_a_recipe() {
    // Every op name, every effect kind: a proposed recipe is never
    // approved by a message, applied or undone.
    let (base, id) = with_recipe(false);
    for name in INGEST_OPS {
        for scope in [MessageScope::Project, MessageScope::All] {
            let mut l = base.clone();
            let op = DoppelOp {
                op: name.into(),
                id: Some(id.clone()),
                kind: Some("yes".into()),
                note: Some("allow those release steps".into()),
                ..DoppelOp::default()
            };
            let mut effects = ingest_as(vec![op], &l, scope).effects;
            for e in &mut effects {
                if e.state == EffectState::Awaiting {
                    e.state = EffectState::Applied;
                }
                apply_to(e, &mut l, true);
                assert_ne!(status(&l), RecipeStatus::Approved, "{name} applied");
                let _ = undo(e, &mut l, now());
                assert_ne!(status(&l), RecipeStatus::Approved, "{name} undone");
                assert!(l.understanding.approved_recipe().is_none());
            }
        }
    }
    // A made-up effect that claims the steps were approved cannot approve
    // them on Undo either: `restore` refuses a before without a click.
    let (mut l, id) = with_recipe(false);
    let mut e = ingest(vec![decline_op(&id)], &l).effects[0].clone();
    apply_to(&mut e, &mut l, false);
    let mut forged: Recipe = serde_json::from_value(e.before.clone().unwrap()).unwrap();
    forged.status = RecipeStatus::Approved;
    e.before = serde_json::to_value(&forged).ok();
    assert_eq!(undo(&mut e, &mut l, now()), Err(UNDO_CHANGED.to_string()));
    assert_eq!(status(&l), RecipeStatus::Declined);
}

#[test]
fn decline_recipe_names_only_a_listed_recipe() {
    let (mut l, id) = with_recipe(true);
    for unknown in ["r000000", "", "v1.2.0"] {
        let r = ingest(vec![decline_op(unknown)], &l);
        assert!(r.effects.is_empty(), "{unknown}");
        assert!(r.wants_reply, "{unknown}");
    }
    l.understanding.recipes[0].status = RecipeStatus::Declined;
    let r = ingest(vec![decline_op(&id)], &l);
    assert!(r.effects.is_empty());
    assert!(r.wants_reply);
}

#[test]
fn declining_needs_a_project() {
    let (l, id) = with_recipe(true);
    let r = ingest_as(vec![decline_op(&id)], &l, MessageScope::All);
    assert_eq!(r.effects.len(), 1);
    assert_eq!(r.effects[0].state, EffectState::Refused);
    assert_eq!(r.effects[0].note.as_deref(), Some(ONE_PROJECT));
}
