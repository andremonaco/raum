use std::collections::BTreeMap;

use serde_json::json;

use super::*;
use crate::doppel::duty::engine::due_now;
use crate::doppel::duty::{Budget, Opened, PaceNeed, Paid, SpendGate, spend_gate, tell};
use crate::doppel::store::{DoppelStore, DutyFilter};
use crate::doppel::tempo::Pace;

/// 4 Dec 2026, 12:00 UTC.
const NOW: u64 = 1_796_385_600_000;
const MIN: u64 = 60 * 1000;
/// When v1.2.0 was tagged: two hours ago.
const T0: u64 = NOW - 120 * MIN;

fn run(workflow: &str, number: u64, start: u64, took_min: u64, conclusion: &str) -> TagRun {
    TagRun {
        workflow: workflow.into(),
        status: if conclusion.is_empty() {
            "in_progress".into()
        } else {
            "completed".into()
        },
        conclusion: conclusion.into(),
        head_sha: "abc1234".into(),
        number,
        created_ms: start,
        updated_ms: start + took_min * MIN,
    }
}

fn released(start: u64, after_min: u64, assets: u32) -> Option<TagRelease> {
    Some(TagRelease {
        published_ms: start + after_min * MIN,
        draft: false,
        prerelease: false,
        assets,
    })
}

/// v1.2.0: CI passed in 9 min, Release in 14 min (run 812), published
/// with 4 assets after 32 min.
fn clean(tag: &str, start: u64) -> ReleaseObservation {
    ReleaseObservation {
        tag: tag.into(),
        release: released(start, 32, 4),
        runs: vec![
            run("Release", 812, start, 14, "success"),
            run("CI", 811, start, 9, "success"),
        ],
    }
}

fn ready() -> Understanding {
    let mut u = Understanding::default();
    u.overview.shown_ms = NOW - 10 * DAY_MS;
    u
}

/// A ready project with the v1.2.0 recipe proposed.
fn proposed() -> (Understanding, String) {
    let mut u = ready();
    let recipe = propose_recipe(&clean("v1.2.0", T0), &u.recipes, NOW).unwrap();
    let id = recipe.id.clone();
    assert!(keep(&mut u, recipe));
    (u, id)
}

/// A ready project whose owner approved the v1.2.0 recipe.
fn approved() -> (Understanding, String) {
    let (mut u, id) = proposed();
    answer(&mut u, &id, true, NOW).unwrap();
    (u, id)
}

#[test]
fn a_clean_release_proposes_one_recipe_after_the_overview() {
    // Before the overview the release is not even read for a recipe.
    let mut u = Understanding::default();
    assert_eq!(tag_to_read(&u, "v1.2.0", None, NOW), None);
    u.overview.shown_ms = NOW - DAY_MS;
    assert_eq!(
        tag_to_read(&u, "v1.2.0", None, NOW).as_deref(),
        Some("v1.2.0")
    );

    let recipe = propose_recipe(&clean("v1.2.0", T0), &u.recipes, NOW).unwrap();
    assert_eq!(recipe.status, RecipeStatus::Proposed);
    assert_eq!(recipe.stage, LifeStage::Release);
    assert_eq!(recipe.learned_from, "v1.2.0");
    assert_eq!(recipe.approved_ms, 0);
    assert!(recipe.id.starts_with('r') && recipe.id.len() == 7);
    let kinds: Vec<&StepKind> = recipe.steps.iter().map(|s| &s.kind).collect();
    assert_eq!(
        kinds,
        [
            &StepKind::Tagged,
            &StepKind::WorkflowPassed {
                workflow: "CI".into()
            },
            &StepKind::WorkflowPassed {
                workflow: "Release".into()
            },
            &StepKind::Published { assets: 4 },
        ]
    );
    // Twice what was observed, at least 15 minutes.
    let windows: Vec<u64> = recipe.steps.iter().map(|s| s.within_ms / MIN).collect();
    assert_eq!(windows, [0, 18, 28, 64]);
    assert_eq!(
        recipe.question(),
        "I saw how v1.2.0 was released: tagged v1.2.0; CI passed in 9 min (run 811); Release \
         passed in 14 min (run 812); published with 4 assets, 32 min after the tag. Shall I \
         check the next release against these steps and tell you which one does not happen?"
    );

    // One at a time: a later clean release proposes nothing while it waits.
    assert!(keep(&mut u, recipe));
    assert_eq!(u.proposed_recipe().unwrap().learned_from, "v1.2.0");
    assert_eq!(
        propose_recipe(&clean("v1.3.0", NOW - 60 * MIN), &u.recipes, NOW),
        None
    );
    assert_eq!(tag_to_read(&u, "v1.3.0", None, NOW), None);
}

#[test]
fn no_recipe_from_a_release_with_a_failed_or_missing_step() {
    let none = |obs: ReleaseObservation| propose_recipe(&obs, &[], NOW);
    let mut failed = clean("v1.2.0", T0);
    failed.runs[1] = run("CI", 811, T0, 9, "failure");
    assert_eq!(none(failed), None);
    let mut running = clean("v1.2.0", T0);
    running.runs[0] = run("Release", 812, T0, 14, "");
    assert_eq!(none(running), None);
    let mut draft = clean("v1.2.0", T0);
    draft.release.as_mut().unwrap().draft = true;
    assert_eq!(none(draft), None);
    let mut prerelease = clean("v1.2.0", T0);
    prerelease.release.as_mut().unwrap().prerelease = true;
    assert_eq!(none(prerelease), None);
    let mut unpublished = clean("v1.2.0", T0);
    unpublished.release = None;
    assert_eq!(none(unpublished), None);
    // Nothing to check but the tag.
    let mut no_workflow = clean("v1.2.0", T0);
    no_workflow.runs.clear();
    assert_eq!(none(no_workflow), None);
    // Published more than a day after the tag.
    let mut slow = clean("v1.2.0", NOW - 3 * DAY_MS);
    slow.release = released(NOW - 3 * DAY_MS, 25 * 60, 4);
    assert_eq!(none(slow), None);

    // A workflow skipped on the tag is not a step; a re-run that passed
    // replaces the failed first run.
    let mut rerun = clean("v1.2.0", T0);
    rerun.runs.push(run("Docs", 813, T0, 1, "skipped"));
    rerun.runs.push(run("CI", 811, T0 - MIN, 5, "failure"));
    let recipe = none(rerun).unwrap();
    assert_eq!(recipe.steps.len(), 4);
}

#[test]
fn a_declined_recipe_is_not_proposed_for_ninety_days() {
    let (mut u, id) = proposed();
    let declined = answer(&mut u, &id, false, NOW).unwrap();
    assert_eq!(
        declined.change.line,
        "I will not check releases against the steps from v1.2.0."
    );
    assert_eq!(u.recipes[0].status, RecipeStatus::Declined);
    let later = |days: u64| NOW + days * DAY_MS;
    let next = |at: u64| clean("v1.3.0", at - 120 * MIN);
    assert_eq!(
        propose_recipe(&next(later(89)), &u.recipes, later(89)),
        None
    );
    assert_eq!(tag_to_read(&u, "v1.3.0", None, later(89)), None);
    let again = propose_recipe(&next(later(90)), &u.recipes, later(90)).unwrap();
    assert_eq!(again.learned_from, "v1.3.0");
    assert!(tag_to_read(&u, "v1.3.0", None, later(90)).is_some());
}

#[test]
fn only_a_click_approves_a_recipe() {
    // The click: Allow approves, writes the release.process entry as the
    // developer's click, and says so.
    let (mut u, id) = proposed();
    let allowed = answer(&mut u, &id, true, NOW + MIN).unwrap();
    assert_eq!(
        allowed.change.line,
        "I will check the next release against the steps from v1.2.0."
    );
    let recipe = u.approved_recipe().unwrap();
    assert_eq!(recipe.approved_ms, NOW + MIN);
    let entry = u.entry(&recipe.entry).unwrap();
    assert_eq!(entry.kind(), "release.process");
    assert_eq!(entry.origin, Origin::DeveloperClick);
    assert!(
        entry
            .text
            .starts_with("Released like v1.2.0: tagged v1.2.0; CI passed")
    );
    // A second click on the same question does nothing.
    assert_eq!(
        answer(&mut u, &id, true, NOW + 2 * MIN),
        Err(Refusal::NotFound)
    );

    // Nothing else reaches Approved: decline, and the Undo of a decline of
    // a recipe that was only proposed, leave it short of it.
    let (mut u, id) = proposed();
    let before = u.recipes[0].clone();
    let change = decline(&mut u, &id, NOW).unwrap();
    let after = u.recipes[0].clone();
    assert_eq!(after.status, RecipeStatus::Declined);
    restore(&mut u, &before, &after).unwrap();
    assert_eq!(u.recipes[0], before);
    assert_eq!(u.recipes[0].status, RecipeStatus::Proposed);
    assert_eq!(
        change.line,
        "I will not check releases against the steps from v1.2.0."
    );
    // A made-up "before" that was approved without a click is refused.
    decline(&mut u, &id, NOW).unwrap();
    let declined = u.recipes[0].clone();
    let forged = Recipe {
        status: RecipeStatus::Approved,
        ..before.clone()
    };
    assert_eq!(restore(&mut u, &forged, &declined), Err(Refusal::Invalid));
    let forged = Recipe {
        status: RecipeStatus::Approved,
        approved_ms: NOW,
        ..before
    };
    assert_eq!(restore(&mut u, &forged, &declined), Err(Refusal::Invalid));
    assert_eq!(u.recipes[0].status, RecipeStatus::Declined);

    // The one exception: the Undo of declining steps the developer
    // approved puts back their own earlier click, its time included.
    let (mut u, id) = approved();
    let before = u.recipes[0].clone();
    decline(&mut u, &id, NOW + DAY_MS).unwrap();
    let after = u.recipes[0].clone();
    let undone = restore(&mut u, &before, &after).unwrap();
    assert_eq!(u.recipes[0], before);
    assert_eq!(u.recipes[0].approved_ms, NOW);
    assert_eq!(
        undone.line,
        "I will check releases against the steps from v1.2.0 again."
    );
    // Once it changed, Undo is refused.
    decline(&mut u, &id, NOW + 2 * DAY_MS).unwrap();
    assert_eq!(restore(&mut u, &before, &after), Err(Refusal::WrongState));
}

#[test]
fn decline_returns_the_recipe_before_and_after() {
    let (mut u, id) = approved();
    let change = decline(&mut u, &id, NOW + DAY_MS).unwrap();
    assert_eq!(change.target, id);
    let before: Recipe = serde_json::from_value(change.before.unwrap()).unwrap();
    let after: Recipe = serde_json::from_value(change.after.unwrap()).unwrap();
    assert_eq!(before.status, RecipeStatus::Approved);
    assert_eq!(after.status, RecipeStatus::Declined);
    assert_eq!(after.declined_ms, NOW + DAY_MS);
    assert_eq!(after, u.recipes[0]);
    assert!(u.approved_recipe().is_none());
    // Unknown, already declined, or replaced: not found.
    assert_eq!(decline(&mut u, &id, NOW), Err(Refusal::NotFound));
    assert_eq!(decline(&mut u, "r000000", NOW), Err(Refusal::NotFound));
    let (mut u, old) = approved();
    let mut renamed = clean("v1.3.0", NOW - 60 * MIN);
    renamed.runs[0].workflow = "Publish".into();
    let update = propose_recipe(&renamed, &u.recipes, NOW).unwrap();
    let new = update.id.clone();
    keep(&mut u, update);
    answer(&mut u, &new, true, NOW).unwrap();
    assert_eq!(decline(&mut u, &old, NOW), Err(Refusal::NotFound));
}

#[test]
fn follow_holds_step_by_step_and_finishes_quietly() {
    let (mut u, id) = approved();
    let recipe = u.approved_recipe().unwrap().clone();
    let start = NOW - 10 * MIN;
    let mut obs = ReleaseObservation {
        tag: "v1.3.0".into(),
        release: None,
        runs: vec![
            run("CI", 900, start, 0, ""),
            run("Release", 901, start, 0, ""),
        ],
    };
    assert_eq!(follow(&recipe, &obs, NOW), Follow::Holding { done: 1 });
    obs.runs[0] = run("CI", 900, start, 8, "success");
    assert_eq!(follow(&recipe, &obs, NOW), Follow::Holding { done: 2 });
    obs.runs[1] = run("Release", 901, start, 15, "success");
    assert_eq!(
        follow(&recipe, &obs, NOW + 10 * MIN),
        Follow::Holding { done: 3 }
    );
    obs.release = released(start, 30, 4);
    assert_eq!(follow(&recipe, &obs, NOW + 25 * MIN), Follow::Held);

    // The duty: free, never paid; done with the quiet line, and no tell.
    let duty = opened_duty(&recipe, "v1.3.0");
    let done = step_duty(&duty, &Follow::Held, &obs, NOW + 25 * MIN).unwrap();
    assert_eq!(done.state, DutyState::Done);
    assert_eq!(
        done.result.as_deref(),
        Some("v1.3.0 was released the usual way.")
    );
    assert_eq!(tell(Some(&duty), &done, NOW + 25 * MIN), None);
    // Its steps now cite this release.
    held(&mut u, &id, &obs);
    let steps = &u.approved_recipe().unwrap().steps;
    assert!(steps.iter().all(|s| s.revision == "v1.3.0"));
    assert_eq!(steps[2].took_ms, 15 * MIN);
    assert_eq!(steps[2].within_ms, 28 * MIN);
}

#[test]
fn follow_names_the_first_step_that_broke_with_last_times_evidence() {
    let (u, _) = approved();
    let recipe = u.approved_recipe().unwrap().clone();
    let start = NOW - 10 * MIN;
    let obs = ReleaseObservation {
        tag: "v1.3.0".into(),
        release: released(start, 9, 4),
        runs: vec![
            run("CI", 900, start, 8, "success"),
            run("Release", 901, start, 6, "failure"),
        ],
    };
    let line = "v1.3.0: Release did not pass. Last time (v1.2.0) it passed in 14 min.";
    assert_eq!(
        follow(&recipe, &obs, NOW),
        Follow::Broke {
            step: 2,
            line: line.into()
        }
    );
    let duty = opened_duty(&recipe, "v1.3.0");
    let how = follow(&recipe, &obs, NOW);
    let blocked = step_duty(&duty, &how, &obs, NOW).unwrap();
    assert_eq!(blocked.state, DutyState::Blocked);
    assert_eq!(blocked.next_actor, Actor::Developer);
    assert_eq!(tell(Some(&duty), &blocked, NOW).unwrap().text, line);
    // Told once: the same answer next beat changes nothing.
    assert_eq!(step_duty(&blocked, &how, &obs, NOW + MIN), None);

    // Fewer assets than last time.
    let mut thin = obs.clone();
    thin.runs[1] = run("Release", 901, start, 14, "success");
    thin.release = released(start, 30, 2);
    assert_eq!(
        follow(&recipe, &thin, NOW + 30 * MIN),
        Follow::Broke {
            step: 3,
            line: "v1.3.0: the release was published with 2 assets, not 4. Last time (v1.2.0) \
                   it was published with 4 assets, 32 min after the tag."
                .into()
        }
    );
}

#[test]
fn a_step_late_past_its_window_breaks() {
    let (u, _) = approved();
    let recipe = u.approved_recipe().unwrap().clone();
    let start = NOW - 60 * MIN;
    let mut obs = ReleaseObservation {
        tag: "v1.3.0".into(),
        release: None,
        runs: vec![
            run("CI", 900, start, 8, "success"),
            run("Release", 901, start, 0, ""),
        ],
    };
    // Release is still running 60 minutes after the tag; its window is 28.
    let late =
        "v1.3.0: Release did not pass within 28 min. Last time (v1.2.0) it passed in 14 min.";
    assert_eq!(
        follow(&recipe, &obs, NOW),
        Follow::Broke {
            step: 2,
            line: late.into()
        }
    );
    // Passing late is still late, and never done on a timeout.
    obs.runs[1] = run("Release", 901, start, 40, "success");
    obs.release = released(start, 50, 4);
    assert!(matches!(
        follow(&recipe, &obs, NOW),
        Follow::Broke { step: 2, .. }
    ));
    // Not published within its window.
    obs.runs[1] = run("Release", 901, start, 14, "success");
    obs.release = None;
    let (start, now) = (NOW - 2 * DAY_MS, NOW);
    obs.runs = vec![
        run("CI", 900, start, 8, "success"),
        run("Release", 901, start, 14, "success"),
    ];
    assert_eq!(
        follow(&recipe, &obs, now),
        Follow::Broke {
            step: 3,
            line: "v1.3.0: the release was not published within 1 h 4 min. Last time (v1.2.0) \
                   it was published with 4 assets, 32 min after the tag."
                .into()
        }
    );
    let duty = opened_duty(&recipe, "v1.3.0");
    let how = follow(&recipe, &obs, now);
    let after = step_duty(&duty, &how, &obs, now).unwrap();
    assert_ne!(after.state, DutyState::Done);
}

#[test]
fn a_renamed_workflow_proposes_an_update_and_keeps_the_old_until_approved() {
    let (mut u, old) = approved();
    // The same release, with Release renamed Publish.
    let mut renamed = clean("v1.3.0", NOW - 60 * MIN);
    renamed.runs[0].workflow = "Publish".into();
    let recipe = u.approved_recipe().unwrap().clone();
    assert!(matches!(
        follow(&recipe, &renamed, NOW),
        Follow::Broke { step: 2, .. }
    ));
    let update = propose_recipe(&renamed, &u.recipes, NOW).unwrap();
    assert_eq!(update.learned_from, "v1.3.0");
    let new = update.id.clone();
    keep(&mut u, update);
    // The old one is still the one checked against.
    assert_eq!(u.approved_recipe().unwrap().id, old);
    assert_eq!(u.proposed_recipe().unwrap().id, new);
    // A release that held every step proposes nothing.
    assert_eq!(
        propose_recipe(&clean("v1.4.0", NOW - 60 * MIN), &u.recipes[..1], NOW),
        None
    );
    // Two workflows gone is not a rename.
    let mut two = clean("v1.4.0", NOW - 60 * MIN);
    two.runs = vec![run("Build", 1, NOW - 60 * MIN, 5, "success")];
    assert_eq!(propose_recipe(&two, &u.recipes[..1], NOW), None);

    let old_entry = u.approved_recipe().unwrap().entry.clone();
    answer(&mut u, &new, true, NOW + MIN).unwrap();
    assert_eq!(u.recipes.len(), 1);
    let now = u.approved_recipe().unwrap();
    assert_eq!(now.id, new);
    assert!(now.workflows().contains("Publish"));
    // The old release.process entry went with it.
    assert!(u.entry(&old_entry).is_none());
    assert!(u.entry(&now.entry).is_some());
}

fn opened_duty(recipe: &Recipe, tag: &str) -> Duty {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    match store
        .open_duty("p", new_duty(recipe, tag, NOW), NOW)
        .unwrap()
    {
        Opened::New(duty) => duty,
        other => panic!("not opened: {other:?}"),
    }
}

#[test]
fn a_recipe_duty_never_takes_a_model_step_or_spends() {
    let (u, _) = approved();
    let recipe = u.approved_recipe().unwrap();
    let new = new_duty(recipe, "v1.3.0", NOW);
    assert_eq!((new.cost_cap_micros, new.run_cap), (0, 0));
    assert_eq!(new.subject, format!("recipe:{}:v1.3.0", recipe.id));
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let Opened::New(duty) = store.open_duty("p", new, NOW).unwrap() else {
        panic!("not opened");
    };
    assert_eq!(duty.kind, DutyKind::Recipe);
    assert_eq!(duty.actions(), ["done", "drop"]);
    // The engine never steps it (no model step, no paid step).
    assert!(due_now(&store, "p", &BTreeMap::new(), NOW + DAY_MS).is_empty());
    assert_eq!(store.duties("p", DutyFilter::Live).len(), 1);
    // And no paid step may start for it, whatever the budget.
    let budget = Budget {
        spent: false,
        pace: Pace::Full,
        frees_at_ms: None,
    };
    let paid = Paid {
        estimate_micros: Some(1),
        need: PaceNeed::Urgent,
    };
    assert!(matches!(
        spend_gate(&duty, Some(paid), budget, NOW),
        SpendGate::Refuse { .. }
    ));
    // Opening it again for the same tag is the same duty.
    assert!(matches!(
        store
            .open_duty("p", new_duty(recipe, "v1.3.0", NOW), NOW + MIN)
            .unwrap(),
        Opened::Existing(_)
    ));
}

#[test]
fn what_is_read_and_when() {
    let (mut u, _) = approved();
    // A later tag of the same shape is read to follow it; one of another
    // shape or the same tag is not, and nothing is read twice in 20 min.
    assert!(tag_to_read(&u, "v1.3.0", None, NOW).is_some());
    u.recipe_tag = "v1.3.0".into();
    assert_eq!(tag_to_read(&u, "v1.3.0", None, NOW), None);
    assert_eq!(
        tag_to_read(&u, "v1.3.0", Some("v1.3.0"), NOW).as_deref(),
        Some("v1.3.0")
    );
    u.recipe_read_ms = NOW;
    assert_eq!(
        tag_to_read(&u, "v1.4.0", Some("v1.3.0"), NOW + 19 * MIN),
        None
    );
    assert!(tag_to_read(&u, "v1.4.0", None, NOW + 20 * MIN).is_some());
    let recipe = u.approved_recipe().unwrap();
    assert!(recipe.fits("v1.10.0"));
    assert!(!recipe.fits("v1.2.0"));
    assert!(!recipe.fits("release-2"));
    assert!(!recipe.fits("vnext"));
}

#[test]
fn the_reads_parse_from_gh() {
    let release = parse_tag_release(&json!({
        "tagName": "v1.2.0",
        "publishedAt": "2026-12-04T10:32:00Z",
        "isDraft": false,
        "isPrerelease": false,
        "assets": [{"name": "a"}, {"name": "b"}]
    }))
    .unwrap();
    assert_eq!(release.assets, 2);
    assert_eq!(release.published_ms, T0 + 32 * MIN);
    assert_eq!(
        parse_tag_release(&json!({"message": "release not found"})),
        None
    );
    let runs = parse_tag_runs(&json!([{
        "workflowName": "Release `x`",
        "status": "completed",
        "conclusion": "SUCCESS",
        "headSha": "abc",
        "number": 812,
        "createdAt": "2026-12-04T10:00:00Z",
        "updatedAt": "2026-12-04T10:14:00Z"
    }, {"status": "completed"}]));
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].workflow, "Release x");
    assert_eq!(runs[0].conclusion, "success");
    assert_eq!(runs[0].updated_ms - runs[0].created_ms, 14 * MIN);
}

#[test]
fn the_prompt_says_releases_are_checked_while_approved() {
    let (u, _) = approved();
    let lines = u.prompt_lines(&[], &crate::doppel::understanding::Hints::default(), NOW);
    assert!(
        lines
            .iter()
            .any(|l| l
                .starts_with("- Releases (checked against the steps you approved from v1.2.0): ")),
        "{lines:?}"
    );
    let (u, _) = proposed();
    let lines = u.prompt_lines(&[], &crate::doppel::understanding::Hints::default(), NOW);
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("checked against the steps"))
    );
}

#[test]
fn an_old_ledger_loads_without_recipes() {
    let u: Understanding = serde_json::from_value(json!({"entries": []})).unwrap();
    assert!(u.recipes.is_empty() && u.recipe_tag.is_empty());
    let (u, _) = approved();
    let back: Understanding = serde_json::from_value(serde_json::to_value(&u).unwrap()).unwrap();
    assert_eq!(back.recipes, u.recipes);
    // A step kind from a newer raum loads, and that recipe is not followed.
    let mut value = serde_json::to_value(&u.recipes[0]).unwrap();
    value["steps"][1]["kind"] = json!({"kind": "healthy", "check": "p1"});
    let newer: Recipe = serde_json::from_value(value).unwrap();
    assert_eq!(newer.steps[1].kind, StepKind::Other);
    assert!(!newer.followable());
}

#[test]
fn the_inventory_keeps_the_newest_tag_even_when_the_release_is_dismissed() {
    use crate::doppel::situation::{ObservedRelease, RELEASE_ID, Situation};
    let release = |tag: &str, at: u64, draft: bool| ObservedRelease {
        tag: tag.into(),
        published_ms: at,
        draft,
        prerelease: false,
    };
    let mut s = Situation::default();
    s.observe_releases(&[release("v1.2.0", T0, false)], NOW);
    assert_eq!(s.inventory.newest_tag, "v1.2.0");
    s.forget(RELEASE_ID).unwrap();
    let list = [
        release("v1.2.0", T0, false),
        release("v1.3.0", NOW, false),
        release("v1.4.0", NOW + MIN, true),
    ];
    assert!(!s.observe_releases(&list, NOW));
    assert_eq!(s.inventory.newest_tag, "v1.3.0");
}
