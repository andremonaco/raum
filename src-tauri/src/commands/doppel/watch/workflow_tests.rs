//! What the CI watch records about a failing workflow so a learned
//! responsibility can tell one incident from another
//! (enable-proactive-doppel, task 4.1): duplicate names, reruns, release
//! tags, partial polls and a confirmed recovery followed by a new failure.

use super::*;
use raum_core::doppel::duty::{Duty, DutyKind, DutyState};
use raum_core::doppel::workflow::{
    Incident, IncidentChange, IncidentState, NO_RECOVERY, RERUN, sync_incidents,
};
use serde_json::json;

const NOW: u64 = 1_796_000_000_000;
const HOUR: u64 = 60 * 60 * 1000;

fn repo() -> Value {
    json!({
        "defaultBranchRef": { "name": "main" },
        "id": "R_kgDOAbc",
        "nameWithOwner": "acme/app"
    })
}

fn run(workflow: &str, workflow_id: u64, run_id: u64, status: &str, conclusion: &str) -> Value {
    json!({
        "workflowName": workflow,
        "workflowDatabaseId": workflow_id,
        "databaseId": run_id,
        "status": status,
        "conclusion": conclusion,
        "url": format!("https://github.com/acme/app/actions/runs/{run_id}"),
        "headSha": format!("{run_id:07}abcdef"),
        "headBranch": "main",
        "event": "push"
    })
}

fn seen_run(obs: &CiObservation, key: &str) -> (u64, u64, bool) {
    match obs.workflows.get(key) {
        Some(Seen::Run {
            workflow,
            run,
            failing,
        }) => (workflow.workflow_id, run.run_id, *failing),
        other => panic!("{key}: {other:?}"),
    }
}

fn why(obs: &CiObservation, key: &str) -> String {
    match obs.workflows.get(key) {
        Some(Seen::Ambiguous { why }) => why.clone(),
        other => panic!("{key}: {other:?}"),
    }
}

fn condition(id: &str, created_at_ms: u64, state: DutyState) -> Duty {
    Duty {
        id: id.into(),
        kind: DutyKind::Condition,
        subject: "ci:ci".into(),
        state,
        created_at_ms,
        closed_at_ms: (!state.is_live()).then_some(created_at_ms + HOUR),
        ..Duty::default()
    }
}

/// Apply `changes` to `incidents` as the store would.
fn applied(mut incidents: Vec<Incident>, changes: Vec<IncidentChange>) -> Vec<Incident> {
    for change in changes {
        match change {
            IncidentChange::Bind(i) => incidents.push(*i),
            IncidentChange::Close { id, state, at_ms } => {
                if let Some(i) = incidents.iter_mut().find(|i| i.id == id) {
                    i.state = state;
                    i.closed_at_ms = Some(at_ms);
                }
            }
            IncidentChange::Quarantine { id, why } => {
                if let Some(i) = incidents.iter_mut().find(|i| i.id == id) {
                    i.quarantine = Some(why);
                }
            }
        }
    }
    incidents
}

#[test]
fn the_newest_finished_run_is_recorded_by_id() {
    let runs = json!([
        run("ci", 11, 103, "in_progress", ""),
        run("ci", 11, 102, "completed", "failure"),
        run("ci", 11, 101, "completed", "success"),
        run("lint", 12, 100, "completed", "success"),
    ]);
    let obs = parse_ci_observation(&repo(), &runs, "main");
    assert_eq!(obs.repo_id, "R_kgDOAbc");
    assert_eq!(obs.repo, "acme/app");
    assert_eq!(obs.default_branch, "main");
    // The same run the fact reads.
    assert_eq!(seen_run(&obs, "ci:ci"), (11, 102, true));
    assert_eq!(seen_run(&obs, "ci:lint"), (12, 100, false));
    let facts = parse_ci_runs(&runs, "main");
    assert_eq!(facts.len(), 1);
    assert!(facts[0].detail.contains("runs/102"));
    let Some(Seen::Run { workflow, run, .. }) = obs.workflows.get("ci:ci") else {
        unreachable!()
    };
    assert_eq!(workflow.scope(), "R_kgDOAbc#11");
    assert_eq!(workflow.branch, "main");
    assert_eq!(run.short_sha(), "0000102");
    assert_eq!(run.event, "push");
}

#[test]
fn two_workflows_with_one_name_cannot_be_told_apart() {
    let runs = json!([
        run("ci", 11, 102, "completed", "failure"),
        run("ci", 14, 101, "completed", "success"),
    ]);
    let obs = parse_ci_observation(&repo(), &runs, "main");
    assert_eq!(why(&obs, "ci:ci"), SHARED_NAME);
}

#[test]
fn runs_without_ids_or_not_pushed_to_the_branch_are_ambiguous() {
    let mut no_ids = run("ci", 0, 102, "completed", "failure");
    no_ids["workflowDatabaseId"] = Value::Null;
    let obs = parse_ci_observation(&repo(), &json!([no_ids]), "main");
    assert_eq!(why(&obs, "ci:ci"), NO_IDS);

    let mut pr = run("ci", 11, 102, "completed", "failure");
    pr["event"] = json!("pull_request");
    let obs = parse_ci_observation(&repo(), &json!([pr]), "main");
    assert_eq!(why(&obs, "ci:ci"), OTHER_BRANCH);

    let mut elsewhere = run("ci", 11, 102, "completed", "failure");
    elsewhere["headBranch"] = json!("feature");
    let obs = parse_ci_observation(&repo(), &json!([elsewhere]), "main");
    assert_eq!(why(&obs, "ci:ci"), OTHER_BRANCH);

    let obs = parse_ci_observation(
        &json!({ "defaultBranchRef": { "name": "main" } }),
        &json!([run("ci", 11, 102, "completed", "failure")]),
        "main",
    );
    assert_eq!(why(&obs, "ci:ci"), NO_REPO);
}

#[test]
fn a_partial_poll_leaves_unseen_workflows_out() {
    let runs = json!([
        run("deploy", 13, 104, "in_progress", ""),
        run("ci", 11, 103, "completed", "failure"),
    ]);
    let obs = parse_ci_observation(&repo(), &runs, "main");
    assert!(!obs.workflows.contains_key("ci:deploy"));
    // `nightly` is not in the window at all: absent, not passing.
    assert!(!obs.workflows.contains_key("ci:nightly"));
    assert_eq!(obs.workflows.len(), 1);
    // A condition of a workflow the poll did not see is not bound.
    let nightly = Duty {
        subject: "ci:nightly".into(),
        ..condition("n1", NOW, DutyState::Open)
    };
    assert!(sync_incidents(Some(&obs), &[nightly], &[], 0, NOW + 1).is_empty());
}

#[test]
fn release_tags_are_never_observed() {
    let runs = json!([run("release", 15, 105, "completed", "failure")]);
    let obs = parse_ci_observation(&repo(), &runs, "main");
    assert!(obs.workflows.keys().all(|k| !k.ends_with("@release")));
    // The release tag's condition binds nothing, whatever the branch reads.
    let tag = Duty {
        subject: "ci:release@release".into(),
        ..condition("r1", NOW, DutyState::Open)
    };
    assert!(sync_incidents(Some(&obs), &[tag], &[], 0, NOW + 1).is_empty());
}

#[test]
fn a_rerun_of_a_counted_failure_is_no_new_incident() {
    // Poll 1: run 77 fails, the condition opens and is bound.
    let first = parse_ci_observation(
        &repo(),
        &json!([run("ci", 11, 77, "completed", "failure")]),
        "main",
    );
    let open = [condition("d1", NOW, DutyState::Open)];
    let incidents = applied(Vec::new(), sync_incidents(Some(&first), &open, &[], 0, NOW));
    assert_eq!(incidents.len(), 1);
    assert!(incidents[0].counts());
    // Poll 2: the rerun is in progress; the previous finished run is read.
    // Nothing new while the condition is the same.
    let rerunning = parse_ci_observation(
        &repo(),
        &json!([
            run("ci", 11, 77, "in_progress", ""),
            run("ci", 11, 76, "completed", "success"),
        ]),
        "main",
    );
    assert!(sync_incidents(Some(&rerunning), &open, &incidents, 0, NOW + 1).is_empty());
    // The condition recovered, then the rerun of run 77 fails again: the
    // new condition is the same run, not a new incident.
    let recovered = [condition("d1", NOW, DutyState::Done)];
    let incidents = applied(
        incidents.clone(),
        sync_incidents(None, &recovered, &incidents, 0, NOW + 2),
    );
    assert_eq!(incidents[0].state, IncidentState::Recovered);
    let again = parse_ci_observation(
        &repo(),
        &json!([run("ci", 11, 77, "completed", "failure")]),
        "main",
    );
    let reopened = [
        condition("d1", NOW, DutyState::Done),
        condition("d2", NOW + 3 * HOUR, DutyState::Open),
    ];
    let changes = sync_incidents(Some(&again), &reopened, &incidents, 0, NOW + 3 * HOUR);
    let incidents = applied(incidents, changes);
    let d2 = incidents.iter().find(|i| i.id == "d2").unwrap();
    assert_eq!(d2.quarantine.as_deref(), Some(RERUN));
}

#[test]
fn a_confirmed_recovery_then_a_new_failure_is_a_new_incident() {
    let fail = |run_id| {
        parse_ci_observation(
            &repo(),
            &json!([run("ci", 11, run_id, "completed", "failure")]),
            "main",
        )
    };
    // Failing, bound.
    let d1 = [condition("d1", NOW, DutyState::Open)];
    let incidents = applied(
        Vec::new(),
        sync_incidents(Some(&fail(10)), &d1, &[], 0, NOW),
    );
    // A new failure while the first never recovered: not a new incident.
    let dropped = [
        condition("d1", NOW, DutyState::Dropped),
        condition("d2", NOW + 2 * HOUR, DutyState::Open),
    ];
    let without = applied(
        incidents.clone(),
        sync_incidents(Some(&fail(12)), &dropped, &incidents, 0, NOW + 2 * HOUR),
    );
    assert_eq!(
        without
            .iter()
            .find(|i| i.id == "d2")
            .unwrap()
            .quarantine
            .as_deref(),
        Some(NO_RECOVERY)
    );
    // A complete poll saw it pass (the condition is done), then it fails
    // with a new run: a new incident that counts.
    let passed = parse_ci_observation(
        &repo(),
        &json!([run("ci", 11, 11, "completed", "success")]),
        "main",
    );
    let done = [condition("d1", NOW, DutyState::Done)];
    let incidents = applied(
        incidents.clone(),
        sync_incidents(Some(&passed), &done, &incidents, 0, NOW + HOUR),
    );
    assert_eq!(incidents[0].state, IncidentState::Recovered);
    let next = [
        condition("d1", NOW, DutyState::Done),
        condition("d2", NOW + 2 * HOUR, DutyState::Open),
    ];
    let incidents = applied(
        incidents.clone(),
        sync_incidents(Some(&fail(12)), &next, &incidents, 0, NOW + 2 * HOUR),
    );
    let d2 = incidents.iter().find(|i| i.id == "d2").unwrap();
    assert!(d2.counts(), "{d2:?}");
    assert_eq!(d2.run.run_id, 12);
}

#[test]
fn the_report_keeps_what_the_ci_poll_observed() {
    let obs = parse_ci_observation(
        &repo(),
        &json!([run("ci", 11, 102, "completed", "failure")]),
        "main",
    );
    let mut report = WatchReport::default();
    report.record_poll(
        WATCH_CI,
        Polled {
            judged: Some(vec!["ci:ci".into()]),
            ci: Some(obs.clone()),
            ..Polled::default()
        },
    );
    // Another source's poll says nothing about CI.
    report.record_poll(WATCH_ISSUES, Polled::default());
    assert_eq!(report.ci, Some(obs));
}
