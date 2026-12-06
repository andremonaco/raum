//! Release recipes wired to the beat (plan 25 §3.18, U9): what one release
//! read proposes, follows and says, and the owner's click.

use super::*;
use raum_core::doppel::DutyState;
use raum_core::doppel::understanding::recipe::{RecipeStatus, TagRelease, TagRun};

const SLUG: &str = "p";
const MIN: u64 = 60 * 1000;

fn service() -> (tempfile::TempDir, DoppelService) {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    (dir, svc)
}

fn run(workflow: &str, number: u64, start: u64, took_min: u64, conclusion: &str) -> TagRun {
    TagRun {
        workflow: workflow.into(),
        status: "completed".into(),
        conclusion: conclusion.into(),
        head_sha: "abc1234".into(),
        number,
        created_ms: start,
        updated_ms: start + took_min * MIN,
    }
}

/// A release of `tag` that started `ago_min` minutes ago; Release passed in
/// `took_min` (or failed), published after 32 minutes with 4 assets.
fn release(tag: &str, start: u64, took_min: u64, conclusion: &str) -> ReleaseObservation {
    ReleaseObservation {
        tag: tag.into(),
        release: Some(TagRelease {
            published_ms: start + 32 * MIN,
            draft: false,
            prerelease: false,
            assets: 4,
        }),
        runs: vec![run("Release", 812, start, took_min, conclusion)],
    }
}

fn ready(svc: &DoppelService) {
    svc.mutate(SLUG, |ledger, now| {
        ledger.understanding.overview.shown_ms = now - 1;
        true
    });
}

fn lines(svc: &DoppelService) -> Vec<String> {
    svc.thread(SLUG, 100).into_iter().map(|m| m.text).collect()
}

/// A ready project whose owner approved the v1.2.0 steps.
fn approved(svc: &DoppelService) {
    ready(svc);
    let now = now_ms();
    settle_recipes(
        svc,
        SLUG,
        &release("v1.2.0", now - 120 * MIN, 14, "success"),
        now,
    );
    let id = svc
        .ledger(SLUG)
        .understanding
        .proposed_recipe()
        .unwrap()
        .id
        .clone();
    answer_recipe(svc, SLUG, &id, true).unwrap();
}

#[test]
fn run_list_for_a_tag_goes_through_the_gh_limit() {
    // Exactly two reads per tag, both `gh` calls made by `release_of_tag`
    // through `gh::run` (the shared process limit): the release with its
    // assets, and the runs on the tag.
    let [view, runs] = super::super::situation::tag_reads("v1.3.0");
    assert_eq!(
        view,
        [
            "release",
            "view",
            "v1.3.0",
            "--json",
            "tagName,publishedAt,isDraft,isPrerelease,assets"
        ]
    );
    assert_eq!(
        runs,
        [
            "run",
            "list",
            "--branch",
            "v1.3.0",
            "--limit",
            "20",
            "--json",
            "workflowName,status,conclusion,headSha,number,createdAt,updatedAt"
        ]
    );
}

#[test]
fn a_clean_release_is_proposed_and_only_the_click_approves_it() {
    let (_dir, svc) = service();
    let now = now_ms();
    let obs = release("v1.2.0", now - 120 * MIN, 14, "success");
    // Before the overview: nothing proposed (the tag is done with, though:
    // that release will not change).
    settle_recipes(&svc, SLUG, &obs, now);
    assert!(svc.ledger(SLUG).understanding.recipes.is_empty());
    svc.mutate(SLUG, |ledger, _| {
        ledger.understanding.recipe_tag.clear();
        true
    });
    ready(&svc);
    settle_recipes(&svc, SLUG, &obs, now);
    let u = svc.ledger(SLUG).understanding;
    let proposed = u.proposed_recipe().unwrap();
    assert_eq!(u.recipe_tag, "v1.2.0");
    assert!(proposed.question().starts_with(
        "I saw how v1.2.0 was released: tagged v1.2.0; Release passed in 14 min (run 812); \
         published with 4 assets, 32 min after the tag."
    ));
    // Nothing is said in the thread until the owner answers.
    assert!(lines(&svc).is_empty());
    let id = proposed.id.clone();
    answer_recipe(&svc, SLUG, &id, true).unwrap();
    assert_eq!(
        lines(&svc),
        ["I will check the next release against the steps from v1.2.0."]
    );
    let u = svc.ledger(SLUG).understanding;
    assert_eq!(u.approved_recipe().unwrap().id, id);
    assert_eq!(
        answer_recipe(&svc, SLUG, &id, false),
        Err(NOT_OPEN.to_string())
    );
}

#[test]
fn a_release_that_broke_the_steps_is_told_once() {
    let (_dir, svc) = service();
    approved(&svc);
    let now = now_ms();
    let obs = release("v1.3.0", now - 20 * MIN, 6, "failure");
    settle_recipes(&svc, SLUG, &obs, now);
    settle_recipes(&svc, SLUG, &obs, now + MIN);
    let line = "v1.3.0: Release did not pass. Last time (v1.2.0) it passed in 14 min.";
    let said: Vec<String> = lines(&svc).into_iter().filter(|l| l == line).collect();
    assert_eq!(said.len(), 1);
    let duties = svc.store().duties(SLUG, DutyFilter::Live);
    let duty = duties.iter().find(|d| d.kind == DutyKind::Recipe).unwrap();
    assert_eq!(duty.state, DutyState::Blocked);
    assert_eq!((duty.cost_cap_micros, duty.run_cap, duty.runs), (0, 0, 0));
    assert_eq!(svc.ledger(SLUG).understanding.recipe_tag, "v1.3.0");
}

#[test]
fn a_release_that_held_gets_a_quiet_line() {
    let (_dir, svc) = service();
    approved(&svc);
    let now = now_ms();
    let start = now - 10 * MIN;
    // Still running, in its window: nothing said, the tag not done with.
    let mut obs = release("v1.3.0", start, 0, "");
    obs.runs[0].status = "in_progress".into();
    obs.release = None;
    settle_recipes(&svc, SLUG, &obs, now);
    assert_eq!(svc.ledger(SLUG).understanding.recipe_tag, "v1.2.0");
    let now = now + 40 * MIN;
    let obs = release("v1.3.0", start, 12, "success");
    settle_recipes(&svc, SLUG, &obs, now);
    assert!(lines(&svc).contains(&"v1.3.0 was released the usual way.".to_string()));
    let duties = svc.store().duties(SLUG, DutyFilter::All);
    let duty = duties.iter().find(|d| d.kind == DutyKind::Recipe).unwrap();
    assert_eq!(duty.state, DutyState::Done);
    let u = svc.ledger(SLUG).understanding;
    assert_eq!(u.recipe_tag, "v1.3.0");
    let recipe = u.approved_recipe().unwrap();
    assert_eq!(recipe.status, RecipeStatus::Approved);
    assert!(recipe.steps.iter().all(|s| s.revision == "v1.3.0"));
    // Read again, it says nothing more.
    let before = lines(&svc).len();
    settle_recipes(&svc, SLUG, &obs, now + MIN);
    assert_eq!(lines(&svc).len(), before);
}
