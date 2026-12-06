//! Fixture-driven tests for the GitHub integration.
//!
//! Everything here is pure: no network, no `gh` binary, no git repo. The
//! fixtures are verbatim shapes of what `gh --json` and the deployments
//! GraphQL query return, so a change in how raum normalises them shows up as a
//! failing assertion rather than as an empty section in the UI.

use std::time::Duration;

use super::gh::{self, GhFailure, GhOut};
use super::pace;
use super::pr_batch::{self, GitConfig, HeadState, Lookup};
use super::pr_service::{
    PUSH_FOLLOW_TICKS, TICK_HOT, TICK_IDLE, TICK_SETTLED, follow_push, tick_for, transitions,
};
use super::repo_service::{cap_environments, newest_per_environment, settled_environments};
use super::review_gate::{
    Adoption, Decision, GateStatus, ReviewGate, ReviewerRun, ReviewerStatus, adopt,
    candidate_merge_blocker, decide, describe, load_records, outcome, pre_pr_key, reviewed_head,
    rollup, worktree_merge_blocker,
};
use super::search::pr_number;
use super::types::{
    CheckBucket, DeploymentsResponse, PrTransitionKind, PullRequest, RawPr, RawRelease, RawRepo,
};
use raum_core::review::gate::GatePosture;

/* ---------- fixtures ---------- */

/// `gh pr view --json …` with a CheckRun + StatusContext mix, everything green.
const PR_VIEW_PASSING: &str = r#"{
  "number": 42,
  "title": "Coalesce PTY output",
  "url": "https://github.com/acme/raum/pull/42",
  "state": "OPEN",
  "isDraft": false,
  "author": { "login": "andre" },
  "baseRefName": "main",
  "headRefName": "feat/coalesce",
  "headRefOid": "1111111111111111111111111111111111111111",
  "reviewDecision": "APPROVED",
  "mergeable": "MERGEABLE",
  "mergeStateStatus": "CLEAN",
  "updatedAt": "2026-09-16T10:00:00Z",
  "statusCheckRollup": [
    { "__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS",
      "detailsUrl": "https://github.com/acme/raum/actions/runs/1", "workflowName": "CI",
      "startedAt": "2026-09-16T09:50:00Z", "completedAt": "2026-09-16T09:55:00Z" },
    { "__typename": "StatusContext", "context": "license/cla", "state": "SUCCESS",
      "targetUrl": "https://cla.example/1", "description": "CLA signed" }
  ]
}"#;

/// One job failed; a second is still running behind it.
const PR_VIEW_FAILING: &str = r#"{
  "number": 43,
  "title": "Flaky merge",
  "url": "https://github.com/acme/raum/pull/43",
  "state": "OPEN",
  "isDraft": false,
  "author": { "login": "andre" },
  "baseRefName": "main",
  "headRefName": "fix/flake",
  "headRefOid": "2222222222222222222222222222222222222222",
  "reviewDecision": "",
  "mergeable": "MERGEABLE",
  "mergeStateStatus": "UNSTABLE",
  "updatedAt": "2026-09-16T11:00:00Z",
  "statusCheckRollup": [
    { "__typename": "CheckRun", "name": "lint", "status": "COMPLETED", "conclusion": "SUCCESS",
      "workflowName": "CI" },
    { "__typename": "CheckRun", "name": "build", "status": "IN_PROGRESS", "conclusion": "",
      "workflowName": "CI" },
    { "__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "FAILURE",
      "detailsUrl": "https://github.com/acme/raum/actions/runs/9", "workflowName": "CI" },
    { "__typename": "CheckRun", "name": "docs", "status": "COMPLETED", "conclusion": "SKIPPED",
      "workflowName": "CI" }
  ]
}"#;

/// Nothing has finished yet.
const PR_VIEW_PENDING: &str = r#"{
  "number": 44, "title": "WIP", "url": "https://github.com/acme/raum/pull/44",
  "state": "OPEN", "isDraft": false, "author": { "login": "andre" },
  "baseRefName": "main", "headRefName": "wip", "headRefOid": "3333333333333333333333333333333333333333",
  "reviewDecision": "REVIEW_REQUIRED", "mergeable": "UNKNOWN", "mergeStateStatus": "BLOCKED",
  "updatedAt": "2026-09-16T12:00:00Z",
  "statusCheckRollup": [
    { "__typename": "CheckRun", "name": "test", "status": "QUEUED", "conclusion": "" }
  ]
}"#;

/// A draft with no CI configured at all.
const PR_VIEW_DRAFT_NO_CHECKS: &str = r#"{
  "number": 45, "title": "Draft idea", "url": "https://github.com/acme/raum/pull/45",
  "state": "OPEN", "isDraft": true, "author": null,
  "baseRefName": "main", "headRefName": "idea", "headRefOid": "4444444444444444444444444444444444444444",
  "reviewDecision": "", "mergeable": "MERGEABLE", "mergeStateStatus": "DRAFT",
  "updatedAt": "2026-09-16T13:00:00Z",
  "statusCheckRollup": []
}"#;

/// `gh pr list --json …` — the search shape, fewer fields.
const PR_LIST: &str = r#"[
  { "number": 42, "title": "Coalesce PTY output", "url": "https://github.com/acme/raum/pull/42",
    "headRefName": "feat/coalesce", "author": { "login": "andre" }, "isDraft": false,
    "reviewDecision": "APPROVED", "updatedAt": "2026-09-16T10:00:00Z",
    "statusCheckRollup": [
      { "__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS" }
    ] },
  { "number": 45, "title": "Draft idea", "url": "https://github.com/acme/raum/pull/45",
    "headRefName": "idea", "author": null, "isDraft": true,
    "reviewDecision": "", "updatedAt": "2026-09-16T13:00:00Z", "statusCheckRollup": [] }
]"#;

const REPO_VIEW: &str = r#"{
  "allow_squash_merge": false,
  "allow_rebase_merge": true,
  "allow_merge_commit": true,
  "delete_branch_on_merge": true,
  "allow_auto_merge": false,
  "full_name": "andremonaco/raum"
}"#;

const RELEASE_LIST: &str = r#"[
  { "tagName": "v0.1.12", "name": "0.1.12", "publishedAt": "2026-09-10T08:00:00Z",
    "isLatest": true, "isDraft": false, "isPrerelease": false },
  { "tagName": "v0.1.11-rc.1", "name": "", "publishedAt": "2026-09-01T08:00:00Z",
    "isLatest": false, "isDraft": false, "isPrerelease": true }
]"#;

/// Two deployments for `prod` (the newer one is listed second on purpose, so
/// the grouping can't pass by accident) plus one per other environment.
const DEPLOYMENTS: &str = r#"{
  "data": { "repository": { "deployments": { "nodes": [
    { "environment": "prod", "state": "INACTIVE", "createdAt": "2026-09-14T08:00:00Z",
      "updatedAt": "2026-09-14T08:05:00Z", "ref": { "name": "main" },
      "commit": { "abbreviatedOid": "aaa1111", "messageHeadline": "old release" },
      "latestStatus": { "state": "INACTIVE", "description": "superseded",
                        "logUrl": "https://logs/1", "environmentUrl": "https://prod.example" } },
    { "environment": "prod", "state": "ACTIVE", "createdAt": "2026-09-16T08:00:00Z",
      "updatedAt": "2026-09-16T08:05:00Z", "ref": { "name": "main" },
      "commit": { "abbreviatedOid": "bbb2222", "messageHeadline": "ship it" },
      "latestStatus": { "state": "SUCCESS", "description": null,
                        "logUrl": "https://logs/2", "environmentUrl": null } },
    { "environment": "dev", "state": "IN_PROGRESS", "createdAt": "2026-09-16T09:00:00Z",
      "updatedAt": "2026-09-16T09:01:00Z", "ref": { "name": "feat/coalesce" },
      "commit": { "abbreviatedOid": "ccc3333", "messageHeadline": "wip" },
      "latestStatus": null },
    { "environment": "staging", "state": "FAILURE", "createdAt": "2026-09-15T09:00:00Z",
      "updatedAt": "2026-09-15T09:10:00Z", "ref": null, "commit": null, "latestStatus": null }
  ] } } }
}"#;

fn parse_pr(json: &str) -> PullRequest {
    serde_json::from_str::<RawPr>(json)
        .expect("fixture must parse")
        .into_pull_request()
}

/* ---------- check normalisation, rollup, ordering ---------- */

#[test]
fn passing_pr_mixes_check_runs_and_status_contexts() {
    let pr = parse_pr(PR_VIEW_PASSING);
    assert_eq!(pr.number, 42);
    assert_eq!(pr.author.as_deref(), Some("andre"));
    assert_eq!(pr.review_decision.as_deref(), Some("APPROVED"));
    assert_eq!(pr.rollup, CheckBucket::Pass);
    assert_eq!(pr.checks.len(), 2);

    let run = &pr.checks[0];
    assert_eq!(run.name, "test");
    assert_eq!(run.workflow.as_deref(), Some("CI"));
    assert_eq!(
        run.url.as_deref(),
        Some("https://github.com/acme/raum/actions/runs/1")
    );
    assert_eq!(run.completed_at.as_deref(), Some("2026-09-16T09:55:00Z"));

    // A StatusContext has no workflow and no timestamps, but it does have a
    // name (its context) and a description.
    let context = &pr.checks[1];
    assert_eq!(context.name, "license/cla");
    assert_eq!(context.bucket, CheckBucket::Pass);
    assert!(context.workflow.is_none());
    assert!(context.started_at.is_none());
    assert_eq!(context.description.as_deref(), Some("CLA signed"));

    assert_eq!(pr.checks_summary.total, 2);
    assert_eq!(pr.checks_summary.pass, 2);
    assert_eq!(pr.checks_summary.fail, 0);
}

#[test]
fn failing_pr_sorts_broken_first_and_rolls_up_to_fail() {
    let pr = parse_pr(PR_VIEW_FAILING);
    assert_eq!(pr.rollup, CheckBucket::Fail, "a failure outranks a pending");
    let order: Vec<(&str, CheckBucket)> = pr
        .checks
        .iter()
        .map(|c| (c.name.as_str(), c.bucket))
        .collect();
    assert_eq!(
        order,
        vec![
            ("test", CheckBucket::Fail),
            ("build", CheckBucket::Pending),
            ("lint", CheckBucket::Pass),
            ("docs", CheckBucket::Skipped),
        ],
    );
    assert_eq!(pr.checks_summary.fail, 1);
    assert_eq!(pr.checks_summary.pending, 1);
    assert_eq!(pr.checks_summary.pass, 1);
    assert_eq!(pr.checks_summary.skipped, 1);
    // gh reports "no review yet" as an empty string, not null.
    assert!(pr.review_decision.is_none());
}

#[test]
fn queued_check_is_pending() {
    let pr = parse_pr(PR_VIEW_PENDING);
    assert_eq!(pr.rollup, CheckBucket::Pending);
    assert_eq!(pr.merge_state_status, "BLOCKED");
}

#[test]
fn draft_without_checks_rolls_up_to_skipped() {
    let pr = parse_pr(PR_VIEW_DRAFT_NO_CHECKS);
    assert!(pr.is_draft);
    assert!(pr.author.is_none(), "a deleted author must not panic");
    assert!(pr.checks.is_empty());
    assert_eq!(pr.rollup, CheckBucket::Skipped);
    assert_eq!(pr.checks_summary.total, 0);
}

#[test]
fn cancelled_run_counts_against_the_pull_request() {
    let json = r#"{ "number": 1, "statusCheckRollup": [
        { "__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "CANCELLED" }
    ] }"#;
    let pr = parse_pr(json);
    assert_eq!(pr.checks[0].bucket, CheckBucket::Cancelled);
    assert_eq!(pr.rollup, CheckBucket::Fail);
    assert_eq!(pr.checks_summary.fail, 1);
    // Absent fields fall back to the neutral wire values, never to empty
    // strings the frontend would have to special-case.
    assert_eq!(pr.state, "OPEN");
    assert_eq!(pr.mergeable, "UNKNOWN");
    assert_eq!(pr.merge_state_status, "UNKNOWN");
}

/* ---------- search + policy + releases ---------- */

#[test]
fn pr_list_decodes_into_summaries() {
    let raw: Vec<RawPr> = serde_json::from_str(PR_LIST).unwrap();
    let rows: Vec<_> = raw
        .into_iter()
        .map(|pr| {
            let path = (pr.head_ref_name == "feat/coalesce").then(|| "/w/coalesce".to_string());
            pr.into_summary(path)
        })
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].rollup, CheckBucket::Pass);
    assert_eq!(rows[0].worktree_path.as_deref(), Some("/w/coalesce"));
    assert_eq!(rows[1].rollup, CheckBucket::Skipped);
    assert!(rows[1].is_draft);
    assert!(rows[1].worktree_path.is_none());

    // Spotlight renders a "1/1" style count per row, so a summary rides along
    // with every search result and comes from the same normalisation the full
    // PR view uses.
    assert_eq!(rows[0].checks_summary.total, 1);
    assert_eq!(rows[0].checks_summary.pass, 1);
    assert_eq!(
        rows[1].checks_summary,
        super::types::ChecksSummary::default()
    );
}

#[test]
fn search_rows_carry_the_same_counts_as_the_full_view() {
    let full = parse_pr(PR_VIEW_FAILING);
    let row = serde_json::from_str::<RawPr>(PR_VIEW_FAILING)
        .unwrap()
        .into_summary(None);
    assert_eq!(row.checks_summary, full.checks_summary);
    assert_eq!(row.checks_summary.fail, 1);
    assert_eq!(row.checks_summary.total, 4);
    assert_eq!(row.rollup, full.rollup);
}

#[test]
fn pr_number_matches_bare_and_hashed_numbers_only() {
    assert_eq!(pr_number("123").as_deref(), Some("123"));
    assert_eq!(pr_number(" #123 ").as_deref(), Some("123"));
    assert!(pr_number("pr:123").is_none());
    assert!(pr_number("coalesce").is_none());
    assert!(pr_number("#").is_none());
}

#[test]
fn merge_policy_defaults_to_the_first_allowed_method() {
    let policy = serde_json::from_str::<RawRepo>(REPO_VIEW)
        .unwrap()
        .into_policy();
    assert!(!policy.squash);
    assert!(policy.rebase);
    assert!(policy.delete_branch_on_merge);
    assert!(!policy.auto_merge_allowed);
    assert_eq!(policy.default_method, super::types::MergeMethod::Rebase);
}

#[test]
fn releases_get_a_tag_url_on_the_remote_host() {
    let raw: Vec<RawRelease> = serde_json::from_str(RELEASE_LIST).unwrap();
    let releases: Vec<_> = raw
        .into_iter()
        .map(|r| r.into_release("github.example.com", "acme", "raum"))
        .collect();
    assert_eq!(
        releases[0].url,
        "https://github.example.com/acme/raum/releases/tag/v0.1.12"
    );
    assert!(releases[0].is_latest);
    // An empty name is "no name", not a release called "".
    assert!(releases[1].name.is_none());
    assert!(releases[1].is_prerelease);
}

/* ---------- deployments ---------- */

#[test]
fn deployments_keep_the_newest_per_environment_and_map_buckets() {
    let response: DeploymentsResponse = serde_json::from_str(DEPLOYMENTS).unwrap();
    let envs = newest_per_environment(response.data.repository.deployments.nodes);
    let names: Vec<&str> = envs.iter().map(|e| e.environment.as_str()).collect();
    // Newest first: dev (09:00 today), prod (08:00 today), staging (yesterday).
    assert_eq!(names, vec!["dev", "prod", "staging"]);

    let prod = &envs[1];
    assert_eq!(prod.state, "ACTIVE", "the older INACTIVE row must lose");
    assert_eq!(prod.bucket, CheckBucket::Pass);
    assert_eq!(prod.sha.as_deref(), Some("bbb2222"));
    // `gh api graphql` emits real `null`s; they must read as "no URL", not
    // sink the whole response.
    assert_eq!(prod.environment_url, None);
    assert_eq!(prod.log_url.as_deref(), Some("https://logs/2"));

    assert_eq!(envs[0].bucket, CheckBucket::Pending);
    assert_eq!(envs[0].git_ref.as_deref(), Some("feat/coalesce"));
    assert_eq!(envs[2].bucket, CheckBucket::Fail);
    // A deployment with no ref/commit/status still renders.
    assert!(envs[2].git_ref.is_none());
    assert!(envs[2].sha.is_none());
}

#[test]
fn deployment_states_map_onto_the_check_buckets() {
    use super::types::deployment_bucket;
    for state in ["ACTIVE", "SUCCESS"] {
        assert_eq!(deployment_bucket(state), CheckBucket::Pass);
    }
    for state in ["FAILURE", "ERROR"] {
        assert_eq!(deployment_bucket(state), CheckBucket::Fail);
    }
    for state in ["PENDING", "QUEUED", "IN_PROGRESS", "WAITING"] {
        assert_eq!(deployment_bucket(state), CheckBucket::Pending);
    }
    for state in ["INACTIVE", "DESTROYED", "ABANDONED", "WHAT_IS_THIS"] {
        assert_eq!(deployment_bucket(state), CheckBucket::Skipped);
    }
}

#[test]
fn environment_cap_keeps_the_newest_plus_checked_out_branches() {
    let response: DeploymentsResponse = serde_json::from_str(DEPLOYMENTS).unwrap();
    let base = newest_per_environment(response.data.repository.deployments.nodes);
    // Rebuild a long list: eight preview environments newer than everything in
    // the fixture, then the fixture's three.
    let mut many: Vec<_> = (0..8)
        .map(|i| {
            let mut env = base[0].clone();
            env.environment = format!("preview-{i}");
            env.created_at = format!("2026-09-17T0{i}:00:00Z");
            env.git_ref = Some(format!("pr-{i}"));
            env
        })
        .collect();
    many.extend(base.iter().cloned());

    let branches = ["feat/coalesce".to_string()].into_iter().collect();
    let capped = cap_environments(many, &branches);
    let names: Vec<&str> = capped.iter().map(|e| e.environment.as_str()).collect();
    assert_eq!(capped.len(), 9, "eight newest plus the branch match");
    assert!(names.contains(&"dev"), "dev is on a checked-out branch");
    assert!(!names.contains(&"prod"), "prod falls off the cap");
}

#[test]
fn deployment_transition_fires_only_when_an_environment_leaves_pending() {
    let response: DeploymentsResponse = serde_json::from_str(DEPLOYMENTS).unwrap();
    let prev = newest_per_environment(response.data.repository.deployments.nodes);
    assert_eq!(prev[0].bucket, CheckBucket::Pending);

    // Nothing moved.
    assert!(settled_environments(&prev, &prev).is_empty());

    // dev finished.
    let mut next = prev.clone();
    next[0].state = "ACTIVE".to_string();
    next[0].bucket = CheckBucket::Pass;
    let settled = settled_environments(&prev, &next);
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].environment, "dev");
    assert_eq!(settled[0].bucket, CheckBucket::Pass);

    // An environment that was already settled does not re-announce itself.
    assert!(settled_environments(&next, &next).is_empty());
}

/* ---------- adaptive tick ---------- */

#[test]
fn tick_follows_the_pull_request_state() {
    let pending = parse_pr(PR_VIEW_PENDING);
    let passing = parse_pr(PR_VIEW_PASSING);
    assert_eq!(tick_for(true, Some(&pending)), TICK_HOT);
    assert_eq!(tick_for(true, Some(&passing)), TICK_SETTLED);
    assert_eq!(tick_for(true, None), TICK_IDLE, "no PR for the branch");
    assert_eq!(
        tick_for(false, Some(&pending)),
        TICK_IDLE,
        "an unavailable path never polls hot",
    );
}

/* ---------- transitions ---------- */

#[test]
fn checks_turning_green_and_breaking_are_both_reported() {
    // Three sightings of one pull request as its checks move.
    let pending = parse_pr(PR_VIEW_PENDING);
    let mut passing = parse_pr(PR_VIEW_PASSING);
    passing.number = pending.number;
    let mut failing = parse_pr(PR_VIEW_FAILING);
    failing.number = pending.number;

    assert_eq!(
        transitions(&pending, &passing),
        vec![
            PrTransitionKind::ChecksPassed,
            PrTransitionKind::ReviewApproved
        ],
    );
    assert_eq!(
        transitions(&pending, &failing),
        vec![PrTransitionKind::ChecksFailed],
    );
    // Still red on the next tick: reported once, not every 10 seconds.
    assert!(transitions(&failing, &failing).is_empty());
    assert!(transitions(&passing, &passing).is_empty());
}

#[test]
fn review_and_merge_edges_are_reported() {
    let base = parse_pr(PR_VIEW_PENDING);

    let mut changes_requested = base.clone();
    changes_requested.review_decision = Some("CHANGES_REQUESTED".to_string());
    assert_eq!(
        transitions(&base, &changes_requested),
        vec![PrTransitionKind::ChangesRequested],
    );

    let mut approved = base.clone();
    approved.review_decision = Some("APPROVED".to_string());
    assert_eq!(
        transitions(&changes_requested, &approved),
        vec![PrTransitionKind::ReviewApproved],
    );

    let mut merged = approved.clone();
    merged.state = "MERGED".to_string();
    assert_eq!(
        transitions(&approved, &merged),
        vec![PrTransitionKind::Merged],
    );
    // A PR that was already merged doesn't announce itself again.
    assert!(transitions(&merged, &merged).is_empty());
}

/// After a branch switch the previous sighting is a different pull request:
/// a red PR followed by someone else's green one is not "checks passed", and
/// an open one followed by a merged one is not "merged".
#[test]
fn edges_are_only_reported_between_sightings_of_the_same_pull_request() {
    let pending = parse_pr(PR_VIEW_PENDING); // #44
    let passing = parse_pr(PR_VIEW_PASSING); // #42
    assert!(transitions(&pending, &passing).is_empty());

    let mut merged_elsewhere = passing.clone();
    merged_elsewhere.state = "MERGED".to_string();
    assert!(transitions(&pending, &merged_elsewhere).is_empty());

    // The same number keeps reporting as before.
    let mut same = pending.clone();
    same.state = "MERGED".to_string();
    assert_eq!(transitions(&pending, &same), vec![PrTransitionKind::Merged]);
}

/* ---------- gh plumbing ---------- */

#[test]
fn branchless_pull_request_is_not_an_error() {
    let no_pr = GhOut {
        stdout: String::new(),
        stderr: "no pull requests found for branch \"feat/x\"".to_string(),
        ok: false,
    };
    assert!(gh::is_no_pr(&no_pr));

    let real_failure = GhOut {
        stdout: String::new(),
        stderr: "gh: Not Found (HTTP 404)".to_string(),
        ok: false,
    };
    assert!(!gh::is_no_pr(&real_failure));
}

#[test]
fn remote_urls_parse_into_host_owner_repo() {
    let cases = [
        ("git@github.com:acme/raum.git", "github.com", "acme", "raum"),
        ("git@github.com:acme/raum", "github.com", "acme", "raum"),
        (
            "ssh://git@github.example.com/acme/raum.git",
            "github.example.com",
            "acme",
            "raum",
        ),
        (
            "ssh://git@github.com:22/acme/raum.git",
            "github.com",
            "acme",
            "raum",
        ),
        (
            "https://github.com/acme/raum.git",
            "github.com",
            "acme",
            "raum",
        ),
        (
            "https://user:token@github.example.com/acme/raum",
            "github.example.com",
            "acme",
            "raum",
        ),
        (
            "  https://GitHub.com/acme/raum/  ",
            "github.com",
            "acme",
            "raum",
        ),
        (
            "git://github.com/acme/raum.git",
            "github.com",
            "acme",
            "raum",
        ),
    ];
    for (url, host, owner, repo) in cases {
        let parsed = gh::parse_remote_url(url).unwrap_or_else(|| panic!("failed to parse {url}"));
        assert_eq!(parsed.host, host, "host of {url}");
        assert_eq!(parsed.owner, owner, "owner of {url}");
        assert_eq!(parsed.repo, repo, "repo of {url}");
    }

    // Not remotes raum can route to GitHub.
    assert!(gh::parse_remote_url("").is_none());
    assert!(gh::parse_remote_url("/srv/git/raum.git").is_none());
    assert!(gh::parse_remote_url("https://github.com/acme").is_none());
}

#[test]
fn only_authenticated_hosts_count_as_available() {
    let hosts = vec!["github.com".to_string(), "github.example.com".to_string()];
    assert!(gh::host_is_authenticated("github.com", &hosts));
    // gh prints hosts lowercase; remotes may not be.
    assert!(gh::host_is_authenticated("GitHub.com", &hosts));
    assert!(!gh::host_is_authenticated("gitlab.com", &hosts));
    assert!(!gh::host_is_authenticated("github.com", &[]));
}

#[test]
fn auth_status_hosts_parse_from_either_stream() {
    // gh ≥ 2.40 shape, written to stderr in some versions and stdout in others.
    let raw = "github.com\n  ✓ Logged in to github.com account andre (keyring)\n\
               github.example.com\n  ✓ Logged in to github.example.com as andre (oauth_token)\n";
    assert_eq!(
        gh::parse_auth_hosts(raw),
        vec!["github.com".to_string(), "github.example.com".to_string()],
    );
    assert!(gh::parse_auth_hosts("You are not logged into any GitHub hosts.").is_empty());
}

#[test]
fn version_is_read_from_the_first_line() {
    let raw = "gh version 2.62.0 (2024-11-14)\nhttps://github.com/cli/cli/releases/tag/v2.62.0\n";
    assert_eq!(gh::parse_version(raw).as_deref(), Some("2.62.0"));
    assert!(gh::parse_version("").is_none());
}

/* ---------- review gate ---------- */

fn gate_config(enabled: bool) -> raum_core::ReviewGateConfig {
    raum_core::ReviewGateConfig {
        enabled,
        ..raum_core::ReviewGateConfig::default()
    }
}

fn reviewer_run(id: &str, status: ReviewerStatus) -> ReviewerRun {
    ReviewerRun {
        id: id.to_string(),
        label: id.to_string(),
        harness: Some(raum_core::AgentKind::Codex),
        status,
        started_at: Some(1),
        finished_at: Some(2),
        detail: None,
        log_path: format!("/logs/{id}.log"),
    }
}

/// A finished run that started at the passing fixture's head.
fn gate_record(status: GateStatus) -> ReviewGate {
    ReviewGate {
        key: "github.com/acme/raum#42".to_string(),
        number: 42,
        path: "/wt/coalesce".to_string(),
        branch: Some("feat/coalesce".to_string()),
        status,
        head_sha: "1111111111111111111111111111111111111111".to_string(),
        reviewed_sha: None,
        started_at: 1,
        finished_at: Some(2),
        reviewers: vec![reviewer_run("codex-review", ReviewerStatus::Passed)],
        posture: GatePosture::Normal,
    }
}

/// The run `gh pr create` asked for, before the pull request existed.
fn pre_pr_record(pr: &PullRequest, status: GateStatus) -> ReviewGate {
    ReviewGate {
        key: pre_pr_key("/repo/.git", &pr.head_ref_name),
        number: 0,
        branch: Some(pr.head_ref_name.clone()),
        head_sha: pr.head_ref_oid.clone(),
        ..gate_record(status)
    }
}

/// A commit that passed before its pull request existed is not reviewed
/// again once the pull request appears: the pull request takes the pre-PR
/// record over, and the usual decision then finds nothing to do.
#[test]
fn a_commit_reviewed_before_its_pull_request_is_not_reviewed_again() {
    let pr = parse_pr(PR_VIEW_PASSING);
    let key = "github.com/acme/raum#42";
    let pre = pre_pr_record(&pr, GateStatus::Passed);
    let Adoption::Take(taken) = adopt(Some(&pre), key, "/wt/moved", &pr) else {
        panic!("not taken over");
    };
    assert_eq!((taken.key.as_str(), taken.number), (key, pr.number));
    assert_eq!(
        (taken.path.as_str(), taken.status),
        ("/wt/moved", GateStatus::Passed)
    );
    assert_eq!(
        decide(&gate_config(true), Some(&taken), &pr),
        Decision::Nothing
    );

    // The shipping reviewer's own fix commit is what the PR was opened on.
    let mut fixed = pre_pr_record(&pr, GateStatus::Passed);
    fixed.head_sha = "0".repeat(40);
    fixed.reviewed_sha = Some(pr.head_ref_oid.clone());
    let Adoption::Take(taken) = adopt(Some(&fixed), key, "/wt", &pr) else {
        panic!("a reviewer's own commit was not taken over");
    };
    assert_eq!(
        decide(&gate_config(true), Some(&taken), &pr),
        Decision::Nothing
    );

    // A verdict travels with it, a failure included: the merge stays blocked.
    let failed = pre_pr_record(&pr, GateStatus::Failed);
    assert!(
        matches!(adopt(Some(&failed), key, "/wt", &pr), Adoption::Take(g) if g.status == GateStatus::Failed)
    );
    // Still running: wait for it rather than start a second review.
    let running = pre_pr_record(&pr, GateStatus::Running);
    assert_eq!(adopt(Some(&running), key, "/wt", &pr), Adoption::Wait);
}

/// The net still reviews what the pre-PR run did not see.
#[test]
fn a_pull_request_the_pre_pr_run_did_not_cover_is_reviewed_by_the_net() {
    let pr = parse_pr(PR_VIEW_PASSING);
    let key = "github.com/acme/raum#42";
    assert_eq!(adopt(None, key, "/wt", &pr), Adoption::None);
    let mut older = pre_pr_record(&pr, GateStatus::Passed);
    older.head_sha = "0".repeat(40);
    assert_eq!(adopt(Some(&older), key, "/wt", &pr), Adoption::None);
    let mut other_branch = pre_pr_record(&pr, GateStatus::Passed);
    other_branch.branch = Some("feat/else".to_string());
    assert_eq!(adopt(Some(&other_branch), key, "/wt", &pr), Adoption::None);
    // A run raum's exit cut short reached no verdict.
    let mut cut = pre_pr_record(&pr, GateStatus::Error);
    cut.finished_at = None;
    assert_eq!(adopt(Some(&cut), key, "/wt", &pr), Adoption::None);
    // Not adopted: the pull request is seen for the first time, as before.
    assert_eq!(decide(&gate_config(true), None, &pr), Decision::FirstSight);
}

#[test]
fn a_pre_pr_key_names_the_repository_and_branch() {
    assert_eq!(
        pre_pr_key("/nonexistent/Repo/.git", "Feat/X"),
        "pre:/nonexistent/repo/.git@feat/x"
    );
}

#[test]
fn a_new_pull_request_is_reviewed_only_while_the_gate_is_on() {
    let pr = parse_pr(PR_VIEW_PASSING);
    assert_eq!(decide(&gate_config(true), None, &pr), Decision::FirstSight);
    assert_eq!(decide(&gate_config(false), None, &pr), Decision::Nothing);

    // On, but nothing to run: gating would block every merge forever.
    let mut no_reviewers = gate_config(true);
    no_reviewers.reviewers.clear();
    assert_eq!(decide(&no_reviewers, None, &pr), Decision::Nothing);
}

#[test]
fn dependabot_merge_needs_a_gate_verdict_for_the_polled_head() {
    let head = parse_pr(PR_VIEW_PASSING).head_ref_oid;
    assert!(candidate_merge_blocker(None, &head).is_some());
    for status in [GateStatus::Running, GateStatus::Failed, GateStatus::Error] {
        assert!(candidate_merge_blocker(Some(&gate_record(status)), &head).is_some());
    }
    let new_head = parse_pr(PR_VIEW_FAILING).head_ref_oid;
    let mut passed = gate_record(GateStatus::Passed);
    assert!(candidate_merge_blocker(Some(&passed), &head).is_none());
    assert!(candidate_merge_blocker(Some(&passed), &new_head).is_some());
    passed.reviewed_sha = Some(new_head.clone());
    assert!(candidate_merge_blocker(Some(&passed), &new_head).is_none());

    let skipped = gate_record(GateStatus::Overridden);
    assert!(candidate_merge_blocker(Some(&skipped), &head).is_none());
    assert!(candidate_merge_blocker(Some(&skipped), &new_head).is_some());
    assert!(candidate_merge_blocker(Some(&gate_record(GateStatus::Exempt)), &new_head).is_none());
}

/// The merge button checks the PR's head as GitHub has it now: a push lands
/// before the next poll hands it to the gate, and the verdict about the
/// previous head must not clear it.
#[test]
fn a_worktree_merge_needs_a_verdict_for_the_current_head() {
    let head = parse_pr(PR_VIEW_PASSING).head_ref_oid;
    let pushed = parse_pr(PR_VIEW_FAILING).head_ref_oid;
    assert!(worktree_merge_blocker(None, &head, true).is_some());
    let mut passed = gate_record(GateStatus::Passed);
    assert!(worktree_merge_blocker(Some(&passed), &head, true).is_none());
    assert!(worktree_merge_blocker(Some(&passed), &pushed, true).is_some());
    // The reviewer's own fix is what it vouched for.
    passed.reviewed_sha = Some(pushed.clone());
    assert!(worktree_merge_blocker(Some(&passed), &pushed, true).is_none());
    // Skipping clears only the head it was made on.
    let skipped = gate_record(GateStatus::Overridden);
    assert!(worktree_merge_blocker(Some(&skipped), &pushed, true).is_some());
    // Without re-reviews on push the last verdict stands, as documented, and
    // an exempt PR stays exempt.
    let passed = gate_record(GateStatus::Passed);
    assert!(worktree_merge_blocker(Some(&passed), &pushed, false).is_none());
    let exempt = gate_record(GateStatus::Exempt);
    assert!(worktree_merge_blocker(Some(&exempt), &pushed, true).is_none());
    // A failed gate blocks whatever the head.
    let failed = gate_record(GateStatus::Failed);
    assert!(worktree_merge_blocker(Some(&failed), &head, false).is_some());
}

/// The worktree is shared with whoever works on the branch. A commit made
/// while the read-only reviewer read is not what it vouched for; the
/// shipping reviewer's own commits are, when proven.
#[test]
fn a_run_vouches_only_for_what_its_last_reviewer_was_given() {
    use raum_core::config::GateRole;
    let before = Some("c".to_string());
    let after = Some("d".to_string());
    assert_eq!(
        reviewed_head(GateRole::Review, before.clone(), after.clone(), true),
        before
    );
    assert_eq!(
        reviewed_head(GateRole::Ship, before.clone(), after.clone(), true),
        after
    );
    // A head the shipping reviewer cannot prove its own is not vouched for.
    assert_eq!(
        reviewed_head(GateRole::Ship, before.clone(), after, false),
        before
    );
}

#[test]
fn drafts_wait_and_closed_pull_requests_are_forgotten() {
    let mut draft = parse_pr(PR_VIEW_PASSING);
    draft.is_draft = true;
    assert_eq!(decide(&gate_config(true), None, &draft), Decision::Nothing);

    let mut merged = parse_pr(PR_VIEW_PASSING);
    merged.state = "MERGED".to_string();
    let record = gate_record(GateStatus::Passed);
    assert_eq!(
        decide(&gate_config(true), Some(&record), &merged),
        Decision::Forget
    );
    assert_eq!(decide(&gate_config(true), None, &merged), Decision::Nothing);
}

#[test]
fn a_reviewed_head_is_not_reviewed_twice() {
    let pr = parse_pr(PR_VIEW_PASSING);
    for status in [
        GateStatus::Running,
        GateStatus::Passed,
        GateStatus::Failed,
        GateStatus::Error,
        GateStatus::Overridden,
        GateStatus::Exempt,
    ] {
        assert_eq!(
            decide(&gate_config(true), Some(&gate_record(status)), &pr),
            Decision::Nothing,
            "{status:?}"
        );
    }
}

#[test]
fn new_commits_restart_the_gate_but_the_reviewers_own_fix_does_not() {
    let mut pr = parse_pr(PR_VIEW_PASSING);
    pr.head_ref_oid = "2222222222222222222222222222222222222222".to_string();

    // Someone pushed: the verdict is about a different commit.
    let passed = gate_record(GateStatus::Passed);
    assert_eq!(
        decide(&gate_config(true), Some(&passed), &pr),
        Decision::Start
    );
    // …also when the user had skipped the old head.
    let skipped = gate_record(GateStatus::Overridden);
    assert_eq!(
        decide(&gate_config(true), Some(&skipped), &pr),
        Decision::Start
    );

    // The new head is the fix the reviewer pushed itself — reviewing it again
    // would loop forever.
    let mut fixed = gate_record(GateStatus::Passed);
    fixed.reviewed_sha = Some(pr.head_ref_oid.clone());
    assert_eq!(
        decide(&gate_config(true), Some(&fixed), &pr),
        Decision::Nothing
    );

    // Re-running switched off, a run in flight, or an exempt PR: left alone.
    let mut no_rerun = gate_config(true);
    no_rerun.rerun_on_push = false;
    assert_eq!(decide(&no_rerun, Some(&passed), &pr), Decision::Nothing);
    for status in [GateStatus::Running, GateStatus::Exempt] {
        assert_eq!(
            decide(&gate_config(true), Some(&gate_record(status)), &pr),
            Decision::Nothing
        );
    }
}

#[test]
fn a_reviewer_passes_only_with_an_explicit_verdict_and_a_clean_exit() {
    assert_eq!(
        outcome(true, "fine\nRAUM_GATE: PASS").0,
        ReviewerStatus::Passed
    );
    assert_eq!(
        outcome(true, "bug\nRAUM_GATE: FAIL").0,
        ReviewerStatus::Failed
    );
    // A FAIL verdict stands even when the process then exited non-zero.
    assert_eq!(outcome(false, "RAUM_GATE: FAIL").0, ReviewerStatus::Failed);
    // No verdict is never a pass, and neither is PASS from a crashed run.
    let (status, detail) = outcome(true, "looks good to me");
    assert_eq!(status, ReviewerStatus::Error);
    assert!(detail.unwrap().contains("RAUM_GATE"));
    assert_eq!(outcome(false, "RAUM_GATE: PASS").0, ReviewerStatus::Error);
    assert_eq!(outcome(false, "").0, ReviewerStatus::Error);
}

#[test]
fn the_gate_passes_only_when_every_reviewer_does() {
    use ReviewerStatus::{Error, Failed, Passed, Queued};
    let runs = |statuses: &[ReviewerStatus]| -> Vec<ReviewerRun> {
        statuses.iter().map(|s| reviewer_run("r", *s)).collect()
    };
    assert_eq!(rollup(&runs(&[Passed, Passed])), GateStatus::Passed);
    assert_eq!(rollup(&runs(&[Passed, Failed])), GateStatus::Failed);
    // An unfinished reviewer outranks a failing one: the run is incomplete.
    assert_eq!(rollup(&runs(&[Failed, Error])), GateStatus::Error);
    assert_eq!(rollup(&runs(&[Passed, Queued])), GateStatus::Error);
}

#[test]
fn only_unfinished_and_failed_gates_block_the_merge() {
    for (status, blocks) in [
        (GateStatus::Running, true),
        (GateStatus::Failed, true),
        (GateStatus::Error, true),
        (GateStatus::Passed, false),
        (GateStatus::Overridden, false),
        (GateStatus::Exempt, false),
    ] {
        assert_eq!(status.blocks_merge(), blocks, "{status:?}");
    }
}

#[test]
fn a_refused_merge_names_the_reviewers() {
    let mut gate = gate_record(GateStatus::Failed);
    gate.reviewers = vec![
        reviewer_run("claude-ship", ReviewerStatus::Passed),
        reviewer_run("codex-review", ReviewerStatus::Failed),
    ];
    assert_eq!(describe(&gate), "Changes needed: codex-review");
}

#[test]
fn a_run_cut_short_by_a_restart_is_reviewed_again() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("review-gates.json");
    let mut running = gate_record(GateStatus::Running);
    running.key = "github.com/acme/raum#43".to_string();
    running.finished_at = None;
    running.reviewers = vec![
        reviewer_run("claude-ship", ReviewerStatus::Passed),
        reviewer_run("codex-review", ReviewerStatus::Running),
    ];
    let records = vec![gate_record(GateStatus::Passed), running];
    std::fs::write(&file, serde_json::to_vec(&records).unwrap()).unwrap();

    let loaded = load_records(&file);
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded["github.com/acme/raum#42"].status, GateStatus::Passed);
    assert!(!loaded["github.com/acme/raum#42"].interrupted());
    // Kept as an unfinished error: blocks the merge, runs again.
    let cut = &loaded["github.com/acme/raum#43"];
    assert!(cut.interrupted());
    assert_eq!(cut.status, GateStatus::Error);
    assert_eq!(cut.finished_at, None);
    assert_eq!(cut.reviewers[0].status, ReviewerStatus::Passed);
    assert_eq!(cut.reviewers[1].status, ReviewerStatus::Error);
    assert_eq!(describe(cut), "Did not finish: codex-review");
    let head = parse_pr(PR_VIEW_PASSING).head_ref_oid;
    assert!(worktree_merge_blocker(Some(cut), &head, true).is_some());
    assert!(worktree_merge_blocker(Some(cut), &head, false).is_some());
    assert!(candidate_merge_blocker(Some(cut), &head).is_some());
    let pr = parse_pr(PR_VIEW_PASSING);
    assert_eq!(decide(&gate_config(true), Some(cut), &pr), Decision::Start);
    // A finished error on the same head is not rerun by itself.
    assert_eq!(
        decide(
            &gate_config(true),
            Some(&gate_record(GateStatus::Error)),
            &pr
        ),
        Decision::Nothing
    );

    // Corrupt or missing state is an empty gate, not a crash.
    std::fs::write(&file, "{ not json").unwrap();
    assert!(load_records(&file).is_empty());
    assert!(load_records(&dir.path().join("absent.json")).is_empty());
}

/// The user ran the gate on a pull request that predates it; raum quit
/// mid-run. The next launch must not fall back to exempt (which lets it
/// merge) but run the review again.
#[test]
fn an_interrupted_manual_run_on_an_exempt_pr_runs_again() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("review-gates.json");
    let mut running = gate_record(GateStatus::Running);
    running.finished_at = None;
    running.reviewers = vec![reviewer_run("claude-ship", ReviewerStatus::Queued)];
    std::fs::write(&file, serde_json::to_vec(&vec![running]).unwrap()).unwrap();

    let loaded = load_records(&file);
    let cut = &loaded["github.com/acme/raum#42"];
    assert_ne!(cut.status, GateStatus::Exempt);
    assert_ne!(cut.status, GateStatus::Passed);
    let pr = parse_pr(PR_VIEW_PASSING);
    // Rerun even with "review again on push" off and the head unchanged.
    let mut no_rerun = gate_config(true);
    no_rerun.rerun_on_push = false;
    assert_eq!(decide(&no_rerun, Some(cut), &pr), Decision::Start);
    assert!(worktree_merge_blocker(Some(cut), &pr.head_ref_oid, false).is_some());
    // The exempt record it replaced would have been left alone.
    assert_eq!(
        decide(&no_rerun, Some(&gate_record(GateStatus::Exempt)), &pr),
        Decision::Nothing
    );
}

/// A push is followed at the hot tick until the PR state moves or the budget
/// runs out — that is what lets the gate see a PR opened right after a push.
#[test]
fn a_push_is_followed_until_the_pull_request_changes() {
    // Nothing owed: the computed tick stands.
    assert_eq!(follow_push(0, false, TICK_IDLE), (0, TICK_IDLE));
    // Owed and unchanged: keep reading fast, one fewer left.
    assert_eq!(
        follow_push(PUSH_FOLLOW_TICKS, false, TICK_IDLE),
        (PUSH_FOLLOW_TICKS - 1, TICK_HOT)
    );
    // The PR showed up (or its head moved): done following.
    assert_eq!(follow_push(3, true, TICK_SETTLED), (0, TICK_SETTLED));
    // The budget ends on its own.
    assert_eq!(follow_push(1, false, TICK_IDLE), (0, TICK_HOT));
}

/* ---------- batched pull-request query ---------- */

/// One `PullRequest` node as the batched GraphQL query returns it: a running
/// and a queued check run (GitHub sends `null` timestamps and conclusion), a
/// skipped one, and two commit statuses, one with no target URL.
const GQL_PR_PENDING: &str = r#"{
  "number": 42,
  "title": "Coalesce PTY output",
  "url": "https://github.com/acme/raum/pull/42",
  "state": "OPEN",
  "isDraft": false,
  "author": { "__typename": "User", "login": "andre" },
  "baseRefName": "main",
  "headRefName": "feat/coalesce",
  "headRefOid": "1111111111111111111111111111111111111111",
  "isCrossRepository": false,
  "reviewDecision": null,
  "mergeable": "MERGEABLE",
  "mergeStateStatus": "BLOCKED",
  "updatedAt": "2026-09-16T10:00:00Z",
  "commits": { "totalCount": 3 },
  "statusCheckRollup": { "nodes": [ { "commit": { "statusCheckRollup": { "contexts": {
    "pageInfo": { "hasNextPage": false },
    "nodes": [
      { "__typename": "CheckRun", "name": "test", "status": "IN_PROGRESS", "conclusion": null,
        "startedAt": "2026-09-16T09:50:00Z", "completedAt": null,
        "detailsUrl": "https://github.com/acme/raum/actions/runs/1/job/2",
        "checkSuite": { "workflowRun": { "workflow": { "name": "CI" } } } },
      { "__typename": "CheckRun", "name": "lint", "status": "QUEUED", "conclusion": null,
        "startedAt": null, "completedAt": null, "detailsUrl": null,
        "checkSuite": { "workflowRun": null } },
      { "__typename": "CheckRun", "name": "docs", "status": "COMPLETED", "conclusion": "SKIPPED",
        "startedAt": "2026-09-16T09:49:00Z", "completedAt": "2026-09-16T09:49:01Z",
        "detailsUrl": "https://github.com/acme/raum/actions/runs/1/job/3",
        "checkSuite": { "workflowRun": { "workflow": { "name": "CI" } } } },
      { "__typename": "StatusContext", "context": "license/cla", "state": "SUCCESS",
        "targetUrl": "https://cla.example/1", "createdAt": "2026-09-16T09:48:00Z" },
      { "__typename": "StatusContext", "context": "raum/review-gate", "state": "PENDING",
        "targetUrl": null, "createdAt": "2026-09-16T09:51:00Z" }
    ] } } } } ] }
}"#;

/// The same pull request as `gh pr view --json …` exports it (shape verified
/// against gh 2.93): `null` check-run timestamps become Go's zero time, a
/// missing conclusion or URL an empty string, a status context's `startedAt`
/// is its `createdAt` and carries no description, `reviewDecision` is `""`,
/// and `commits` is the commit list itself.
const GH_PR_PENDING: &str = r#"{
  "number": 42,
  "title": "Coalesce PTY output",
  "url": "https://github.com/acme/raum/pull/42",
  "state": "OPEN",
  "isDraft": false,
  "author": { "id": "U_1", "is_bot": false, "login": "andre", "name": "André" },
  "baseRefName": "main",
  "headRefName": "feat/coalesce",
  "headRefOid": "1111111111111111111111111111111111111111",
  "reviewDecision": "",
  "mergeable": "MERGEABLE",
  "mergeStateStatus": "BLOCKED",
  "updatedAt": "2026-09-16T10:00:00Z",
  "commits": [ { "oid": "a" }, { "oid": "b" }, { "oid": "c" } ],
  "statusCheckRollup": [
    { "__typename": "CheckRun", "name": "test", "workflowName": "CI", "status": "IN_PROGRESS",
      "conclusion": "", "startedAt": "2026-09-16T09:50:00Z",
      "completedAt": "0001-01-01T00:00:00Z",
      "detailsUrl": "https://github.com/acme/raum/actions/runs/1/job/2" },
    { "__typename": "CheckRun", "name": "lint", "workflowName": "", "status": "QUEUED",
      "conclusion": "", "startedAt": "0001-01-01T00:00:00Z",
      "completedAt": "0001-01-01T00:00:00Z", "detailsUrl": "" },
    { "__typename": "CheckRun", "name": "docs", "workflowName": "CI", "status": "COMPLETED",
      "conclusion": "SKIPPED", "startedAt": "2026-09-16T09:49:00Z",
      "completedAt": "2026-09-16T09:49:01Z",
      "detailsUrl": "https://github.com/acme/raum/actions/runs/1/job/3" },
    { "__typename": "StatusContext", "context": "license/cla", "state": "SUCCESS",
      "targetUrl": "https://cla.example/1", "startedAt": "2026-09-16T09:48:00Z" },
    { "__typename": "StatusContext", "context": "raum/review-gate", "state": "PENDING",
      "targetUrl": "", "startedAt": "2026-09-16T09:51:00Z" }
  ]
}"#;

/// `gh` exports a time GitHub reports as null as Go's zero time. A queued
/// check must read as not started and a running one as not finished.
#[test]
fn zero_time_check_timestamps_read_as_unset() {
    let pr = parse_pr(GH_PR_PENDING);
    let by_name = |name: &str| pr.checks.iter().find(|c| c.name == name).unwrap();

    let running = by_name("test");
    assert_eq!(running.started_at.as_deref(), Some("2026-09-16T09:50:00Z"));
    assert!(running.completed_at.is_none());

    let queued = by_name("lint");
    assert!(queued.started_at.is_none());
    assert!(queued.completed_at.is_none());

    let done = by_name("docs");
    assert_eq!(done.completed_at.as_deref(), Some("2026-09-16T09:49:01Z"));
}

/// A whole batched answer for five branches of `acme/raum`.
fn batch_fixture() -> String {
    format!(
        r#"{{ "data": {{ "repository": {{
  "defaultBranchRef": {{ "name": "main" }},
  "h0": {{ "nodes": [
    {GQL_PR_PENDING},
    {{ "number": 30, "title": "First try", "url": "https://github.com/acme/raum/pull/30",
       "state": "CLOSED", "isDraft": false, "author": {{ "__typename": "User", "login": "andre" }},
       "baseRefName": "main", "headRefName": "feat/coalesce",
       "headRefOid": "0000000000000000000000000000000000000030", "isCrossRepository": false,
       "reviewDecision": null, "mergeable": "UNKNOWN", "mergeStateStatus": "UNKNOWN",
       "updatedAt": "2026-09-01T10:00:00Z", "commits": {{ "totalCount": 1 }},
       "statusCheckRollup": {{ "nodes": [] }} }}
  ] }},
  "h1": {{ "nodes": [
    {{ "number": 50, "title": "Fork main", "url": "https://github.com/acme/raum/pull/50",
       "state": "OPEN", "isDraft": false, "author": {{ "__typename": "User", "login": "someone" }},
       "baseRefName": "main", "headRefName": "main",
       "headRefOid": "0000000000000000000000000000000000000050", "isCrossRepository": true,
       "reviewDecision": "REVIEW_REQUIRED", "mergeable": "MERGEABLE", "mergeStateStatus": "BLOCKED",
       "updatedAt": "2026-09-15T10:00:00Z", "commits": {{ "totalCount": 2 }},
       "statusCheckRollup": {{ "nodes": [ {{ "commit": {{ "statusCheckRollup": null }} }} ] }} }},
    {{ "number": 10, "title": "Old main PR", "url": "https://github.com/acme/raum/pull/10",
       "state": "MERGED", "isDraft": false, "author": {{ "__typename": "User", "login": "andre" }},
       "baseRefName": "release", "headRefName": "main",
       "headRefOid": "0000000000000000000000000000000000000010", "isCrossRepository": false,
       "reviewDecision": "APPROVED", "mergeable": "UNKNOWN", "mergeStateStatus": "UNKNOWN",
       "updatedAt": "2026-01-01T10:00:00Z", "commits": {{ "totalCount": 9 }},
       "statusCheckRollup": {{ "nodes": [] }} }}
  ] }},
  "h2": {{ "nodes": [] }},
  "h3": {{ "nodes": [
    {{ "number": 61, "title": "chore(release): v1", "url": "https://github.com/acme/raum/pull/61",
       "state": "MERGED", "isDraft": false,
       "author": {{ "__typename": "Bot", "login": "github-actions" }},
       "baseRefName": "main", "headRefName": "release/v1",
       "headRefOid": "0000000000000000000000000000000000000061", "isCrossRepository": false,
       "reviewDecision": null, "mergeable": "UNKNOWN", "mergeStateStatus": "UNKNOWN",
       "updatedAt": "2026-09-10T10:00:00Z", "commits": {{ "totalCount": 124 }},
       "statusCheckRollup": {{ "nodes": [ {{ "commit": {{ "statusCheckRollup": null }} }} ] }} }},
    {{ "number": 60, "title": "chore(release): v1 (old)", "url": "https://github.com/acme/raum/pull/60",
       "state": "CLOSED", "isDraft": false,
       "author": {{ "__typename": "Bot", "login": "github-actions" }},
       "baseRefName": "main", "headRefName": "release/v1",
       "headRefOid": "0000000000000000000000000000000000000060", "isCrossRepository": false,
       "reviewDecision": null, "mergeable": "UNKNOWN", "mergeStateStatus": "UNKNOWN",
       "updatedAt": "2026-09-09T10:00:00Z", "commits": {{ "totalCount": 1 }},
       "statusCheckRollup": {{ "nodes": [] }} }}
  ] }},
  "h4": {{ "nodes": [
    {{ "number": 70, "title": "Typo", "url": "https://github.com/acme/raum/pull/70",
       "state": "OPEN", "isDraft": false, "author": {{ "__typename": "User", "login": "drive-by" }},
       "baseRefName": "main", "headRefName": "patch-1",
       "headRefOid": "0000000000000000000000000000000000000070", "isCrossRepository": true,
       "reviewDecision": null, "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN",
       "updatedAt": "2026-09-14T10:00:00Z", "commits": {{ "totalCount": 1 }},
       "statusCheckRollup": {{ "nodes": [ {{ "commit": {{ "statusCheckRollup": {{ "contexts": {{
         "pageInfo": {{ "hasNextPage": false }},
         "nodes": [ {{ "__typename": "CheckRun", "name": "test", "status": "COMPLETED",
                       "conclusion": "FAILURE", "startedAt": "2026-09-14T09:00:00Z",
                       "completedAt": "2026-09-14T09:05:00Z", "detailsUrl": null,
                       "checkSuite": null }} ] }} }} }} }} ] }} }},
    {{ "number": 65, "title": "Our patch-1", "url": "https://github.com/acme/raum/pull/65",
       "state": "CLOSED", "isDraft": true, "author": null,
       "baseRefName": "main", "headRefName": "patch-1",
       "headRefOid": "0000000000000000000000000000000000000065", "isCrossRepository": false,
       "reviewDecision": null, "mergeable": "CONFLICTING", "mergeStateStatus": "DIRTY",
       "updatedAt": "2026-08-14T10:00:00Z", "commits": {{ "totalCount": 2 }},
       "statusCheckRollup": {{ "nodes": [ {{ "commit": {{ "statusCheckRollup": {{ "contexts": {{
         "pageInfo": {{ "hasNextPage": false }},
         "nodes": [ {{ "__typename": "CheckRun", "name": "test", "status": "COMPLETED",
                       "conclusion": "FAILURE", "startedAt": "2026-08-14T09:00:00Z",
                       "completedAt": "2026-08-14T09:05:00Z",
                       "detailsUrl": "https://github.com/acme/raum/actions/runs/7",
                       "checkSuite": {{ "workflowRun": {{ "workflow": {{ "name": "CI" }} }} }} }} ] }} }} }} }} ] }} }}
  ] }}
}} }} }}"#
    )
}

fn batch_answer() -> pr_batch::BatchAnswer {
    pr_batch::parse_batch(&batch_fixture(), 5).expect("batch fixture must parse")
}

fn pick(answer: &pr_batch::BatchAnswer, i: usize, head: &str) -> Option<PullRequest> {
    pr_batch::select_pr(
        answer.heads[i].clone(),
        head,
        None,
        answer.default_branch.as_deref(),
    )
    .map(pr_batch::GqlPr::into_pull_request)
}

/// The whole point of the batch: the UI, the notifications and the review
/// gate must not be able to tell which path a value came from.
#[test]
fn a_batched_pull_request_equals_what_gh_pr_view_exports() {
    let batched = serde_json::from_str::<pr_batch::GqlPr>(GQL_PR_PENDING)
        .expect("GraphQL fixture must parse")
        .into_pull_request();
    assert_eq!(batched, parse_pr(GH_PR_PENDING));

    assert_eq!(batched.rollup, CheckBucket::Pending);
    assert_eq!(batched.commit_count, 3);
    assert!(batched.review_decision.is_none());
    let lint = batched.checks.iter().find(|c| c.name == "lint").unwrap();
    assert_eq!(lint.bucket, CheckBucket::Pending);
    assert!(lint.workflow.is_none() && lint.url.is_none());
    let gate = batched
        .checks
        .iter()
        .find(|c| c.name == "raum/review-gate")
        .unwrap();
    assert!(gate.url.is_none() && gate.description.is_none());
}

#[test]
fn batch_selection_follows_gh_pr_view() {
    let answer = batch_answer();
    assert_eq!(answer.default_branch.as_deref(), Some("main"));

    // The open PR wins over the older closed one from the same branch.
    let coalesce = pick(&answer, 0, "feat/coalesce").unwrap();
    assert_eq!(coalesce.number, 42);
    assert_eq!(coalesce.state, "OPEN");

    // The default branch: a fork's open PR never matches, and a merged one
    // does not count there.
    assert!(pick(&answer, 1, "main").is_none());

    // A branch nobody opened a PR for.
    assert!(pick(&answer, 2, "fix/flake").is_none());

    // A fork PR with the same branch name is skipped; our own closed draft is
    // still this branch's pull request, as with gh.
    let patch = pick(&answer, 4, "patch-1").unwrap();
    assert_eq!(patch.number, 65);
    assert_eq!(patch.state, "CLOSED");
    assert!(patch.is_draft);
    assert!(patch.author.is_none(), "a deleted author must not panic");
    assert_eq!(patch.rollup, CheckBucket::Fail);
    assert_eq!(patch.checks[0].workflow.as_deref(), Some("CI"));
}

#[test]
fn a_merged_pull_request_still_belongs_to_the_branch_and_reads_like_gh() {
    let answer = batch_answer();
    let release = pick(&answer, 3, "release/v1").unwrap();
    // No open PR: the newest one, merged, as gh shows it. The gate forgets it
    // and the poller can report the merge edge.
    assert_eq!(release.number, 61);
    assert_eq!(release.state, "MERGED");
    // gh exports a bot author as `app/<login>`.
    assert_eq!(release.author.as_deref(), Some("app/github-actions"));
    // gh's commit list is one page of 100.
    assert_eq!(release.commit_count, 100);
    // A commit without a check rollup: no CI here, neither green nor red.
    assert!(release.checks.is_empty());
    assert_eq!(release.rollup, CheckBucket::Skipped);

    let mut open = release.clone();
    open.state = "OPEN".to_string();
    assert_eq!(transitions(&open, &release), vec![PrTransitionKind::Merged]);
}

#[test]
fn a_base_filter_narrows_the_candidates() {
    let answer = batch_answer();
    // `branch.<name>.gh-merge-base` naming another base: no match.
    assert!(
        pr_batch::select_pr(
            answer.heads[0].clone(),
            "feat/coalesce",
            Some("release"),
            answer.default_branch.as_deref()
        )
        .is_none()
    );
    // Off the default branch, a merged PR into the named base matches.
    let old = pr_batch::select_pr(answer.heads[1].clone(), "main", Some("release"), None).unwrap();
    assert_eq!(old.number, 10);
}

#[test]
fn more_checks_than_a_page_are_left_to_gh_pr_view() {
    let truncated = GQL_PR_PENDING.replace(r#""hasNextPage": false"#, r#""hasNextPage": true"#);
    let pr: pr_batch::GqlPr = serde_json::from_str(&truncated).unwrap();
    assert!(pr.checks_truncated());
    let pr: pr_batch::GqlPr = serde_json::from_str(GQL_PR_PENDING).unwrap();
    assert!(!pr.checks_truncated());
}

#[test]
fn the_batch_query_has_one_alias_per_branch() {
    let query = pr_batch::batch_query(3);
    assert!(query.contains("$owner: String!, $repo: String!, $h0: String!"));
    assert!(query.contains("$h2: String!"));
    assert!(query.contains("h2: pullRequests(headRefName: $h2"));
    assert!(!query.contains("$h3"));
    assert!(query.contains("defaultBranchRef { name }"));
    assert!(query.contains("fragment pr on PullRequest"));
    assert!(query.contains("contexts(first: 100)"));
    // Exactly the fields gh pr view is asked for, never the commit payload.
    assert!(query.contains("commits { totalCount }"));
    assert!(!query.contains("authors"));
}

#[test]
fn a_broken_batch_answer_is_an_error_not_an_empty_one() {
    assert!(pr_batch::parse_batch(r#"{ "data": { "repository": null } }"#, 1).is_err());
    assert!(pr_batch::parse_batch("not json", 1).is_err());
    let missing =
        r#"{ "data": { "repository": { "defaultBranchRef": null, "h0": { "nodes": [] } } } }"#;
    assert!(pr_batch::parse_batch(missing, 2).is_err());
    // `null` connections and `null` items read as "no PRs".
    let nulls = r#"{ "data": { "repository": { "defaultBranchRef": null,
        "h0": null, "h1": { "nodes": null }, "h2": { "nodes": [null] } } } }"#;
    let answer = pr_batch::parse_batch(nulls, 3).unwrap();
    assert!(answer.default_branch.is_none());
    assert!(answer.heads.iter().all(Vec::is_empty));
}

/* ---------- worktree branch lookup ---------- */

#[test]
fn head_files_name_the_branch_or_nothing() {
    assert_eq!(
        pr_batch::parse_head("ref: refs/heads/feat/coalesce\n"),
        HeadState::Branch("feat/coalesce".to_string())
    );
    assert_eq!(
        pr_batch::parse_head("1111111111111111111111111111111111111111\n"),
        HeadState::Detached
    );
    assert_eq!(
        pr_batch::parse_head("ref: refs/remotes/origin/main"),
        HeadState::Detached
    );
    assert_eq!(pr_batch::parse_head(""), HeadState::Unreadable);
}

#[test]
fn head_is_read_from_main_and_linked_worktrees() {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("repo");
    std::fs::create_dir_all(main.join(".git/worktrees/feat")).unwrap();
    std::fs::write(main.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(
        main.join(".git/worktrees/feat/HEAD"),
        "ref: refs/heads/feat/x\n",
    )
    .unwrap();

    let linked = tmp.path().join("feat");
    std::fs::create_dir_all(&linked).unwrap();
    std::fs::write(
        linked.join(".git"),
        format!("gitdir: {}\n", main.join(".git/worktrees/feat").display()),
    )
    .unwrap();
    // A relative pointer resolves against the worktree.
    let relative = tmp.path().join("rel");
    std::fs::create_dir_all(&relative).unwrap();
    std::fs::write(
        relative.join(".git"),
        "gitdir: ../repo/.git/worktrees/feat\n",
    )
    .unwrap();

    assert_eq!(
        pr_batch::head_of(&main),
        HeadState::Branch("main".to_string())
    );
    assert_eq!(
        pr_batch::head_of(&linked),
        HeadState::Branch("feat/x".to_string())
    );
    assert_eq!(
        pr_batch::head_of(&relative),
        HeadState::Branch("feat/x".to_string())
    );
    assert_eq!(
        pr_batch::head_of(&tmp.path().join("gone")),
        HeadState::Unreadable
    );
}

/// `git config -z --get-regexp` output, as git prints it: lowercase sections
/// and variables, branch and remote names verbatim.
fn config(entries: &[(&str, &str)]) -> GitConfig {
    let mut raw = String::new();
    for (key, value) in entries {
        raw.push_str(key);
        raw.push('\n');
        raw.push_str(value);
        raw.push('\0');
    }
    GitConfig::parse_z(&raw)
}

fn batch(head: &str, base: Option<&str>) -> Lookup {
    Lookup::Batch {
        head: head.to_string(),
        base: base.map(str::to_string),
    }
}

#[test]
fn ordinary_branches_are_batched() {
    let cfg = config(&[
        ("remote.origin.url", "https://github.com/acme/raum.git"),
        ("branch.dev.remote", "origin"),
        ("branch.dev.merge", "refs/heads/dev"),
        // Created from origin/main and never pushed: gh still looks for the
        // local name (push.default is simple).
        ("branch.feat.x.remote", "origin"),
        ("branch.feat.x.merge", "refs/heads/main"),
        ("branch.local.remote", "."),
        ("branch.local.merge", "refs/heads/dev"),
        ("branch.based.gh-merge-base", "release"),
    ]);
    assert!(cfg.base_is_origin());
    assert_eq!(cfg.lookup("dev"), batch("dev", None));
    assert_eq!(cfg.lookup("feat.x"), batch("feat.x", None));
    assert_eq!(cfg.lookup("local"), batch("local", None));
    assert_eq!(cfg.lookup("never-pushed"), batch("never-pushed", None));
    assert_eq!(cfg.lookup("based"), batch("based", Some("release")));
    assert_eq!(GitConfig::parse_z("").lookup("x"), batch("x", None));
}

#[test]
fn branches_gh_would_resolve_elsewhere_are_delegated() {
    let fork = config(&[
        ("remote.origin.url", "https://github.com/acme/raum.git"),
        ("remote.fork.url", "https://github.com/me/raum.git"),
        ("branch.a.pushremote", "fork"),
        ("branch.b.remote", "fork"),
        ("branch.b.merge", "refs/heads/b"),
        ("branch.c.remote", "https://github.com/someone/raum.git"),
        ("branch.c.merge", "refs/pull/12/head"),
        ("branch.d.remote", "origin"),
        ("branch.d.merge", "refs/pull/13/head"),
    ]);
    for branch in ["a", "b", "c", "d"] {
        assert_eq!(fork.lookup(branch), Lookup::Delegate, "{branch}");
    }
    // A plain branch next to them is still batched.
    assert_eq!(fork.lookup("e"), batch("e", None));

    let push_default = config(&[("remote.pushdefault", "fork")]);
    assert_eq!(push_default.lookup("x"), Lookup::Delegate);
    let push_origin = config(&[("remote.pushdefault", "origin")]);
    assert_eq!(push_origin.lookup("x"), batch("x", None));

    // push.default = upstream pushes to the merge ref's name.
    let upstream = config(&[
        ("push.default", "upstream"),
        ("branch.x.remote", "origin"),
        ("branch.x.merge", "refs/heads/y"),
        ("branch.z.remote", "origin"),
        ("branch.z.merge", "refs/heads/z"),
    ]);
    assert_eq!(upstream.lookup("x"), Lookup::Delegate);
    assert_eq!(upstream.lookup("z"), batch("z", None));

    // A push refspec renames what lands on origin.
    let refspec = config(&[("remote.origin.push", "refs/heads/*:refs/heads/me/*")]);
    assert_eq!(refspec.lookup("x"), Lookup::Delegate);
}

#[test]
fn the_gh_base_repository_must_be_origin_for_the_batch() {
    let origin_only = config(&[("remote.origin.url", "git@github.com:acme/raum.git")]);
    assert!(origin_only.base_is_origin());
    // Another remote with a neutral name does not change gh's pick.
    let mirror = config(&[
        ("remote.origin.url", "git@github.com:acme/raum.git"),
        ("remote.mirror.url", "git@github.com:me/raum.git"),
    ]);
    assert!(mirror.base_is_origin());
    // `upstream` (and `github`) outrank `origin` in gh.
    for name in ["upstream", "github", "Upstream"] {
        let key = format!("remote.{name}.url");
        let cfg = config(&[
            ("remote.origin.url", "git@github.com:me/raum.git"),
            (key.as_str(), "git@github.com:acme/raum.git"),
        ]);
        assert!(!cfg.base_is_origin(), "{name}");
    }
    // `gh repo set-default` decides outright.
    let set_upstream = config(&[
        ("remote.origin.url", "git@github.com:me/raum.git"),
        ("remote.mine.url", "git@github.com:acme/raum.git"),
        ("remote.mine.gh-resolved", "base"),
    ]);
    assert!(!set_upstream.base_is_origin());
    let set_origin = config(&[
        ("remote.origin.url", "git@github.com:acme/raum.git"),
        ("remote.origin.gh-resolved", "base"),
        ("remote.upstream.url", "git@github.com:other/raum.git"),
    ]);
    assert!(set_origin.base_is_origin());
}

/* ---------- pacing ---------- */

#[test]
fn failures_back_off_exponentially_up_to_a_ceiling() {
    assert_eq!(pace::error_backoff(0), pace::BACKOFF_BASE);
    assert_eq!(pace::error_backoff(1), Duration::from_secs(30));
    assert_eq!(pace::error_backoff(2), Duration::from_secs(60));
    assert_eq!(pace::error_backoff(3), Duration::from_secs(120));
    assert_eq!(pace::error_backoff(5), Duration::from_secs(480));
    assert_eq!(pace::error_backoff(6), pace::BACKOFF_MAX);
    assert_eq!(pace::error_backoff(u32::MAX), pace::BACKOFF_MAX);
}

#[test]
fn jitter_stays_within_ten_percent() {
    let tick = Duration::from_secs(100);
    assert_eq!(pace::jittered(tick, 0.0), tick);
    assert_eq!(pace::jittered(tick, 1.0), Duration::from_secs(110));
    assert_eq!(pace::jittered(tick, -1.0), Duration::from_secs(90));
    // Out-of-range input is clamped, never a negative or doubled tick.
    assert_eq!(pace::jittered(tick, 7.0), Duration::from_secs(110));
    for _ in 0..200 {
        let t = pace::jitter(tick);
        assert!(t >= Duration::from_secs(90) && t <= Duration::from_secs(110));
    }
}

#[test]
fn a_focus_right_after_a_read_does_not_read_again() {
    assert!(!pace::focus_is_fresh(None), "never read: read");
    assert!(pace::focus_is_fresh(Some(Duration::from_secs(3))));
    assert!(!pace::focus_is_fresh(Some(pace::FOCUS_FRESHNESS)));
    assert!(!pace::focus_is_fresh(Some(Duration::from_secs(600))));
}

/* ---------- gh failure classification ---------- */

#[test]
fn gh_failures_are_classified_from_stderr() {
    // Primary limits, GraphQL and REST, as gh prints them.
    for stderr in [
        "GraphQL: API rate limit already exceeded for user ID 1.",
        "gh: API rate limit exceeded for user ID 1.",
        "HTTP 403: API rate limit exceeded for 1.2.3.4. (https://api.github.com/repos/a/b)",
        "HTTP 429: Too Many Requests (https://api.github.com/graphql)",
    ] {
        assert_eq!(
            gh::classify_failure(stderr),
            GhFailure::RateLimit,
            "{stderr}"
        );
    }
    for stderr in [
        "HTTP 403: You have exceeded a secondary rate limit. Please wait a few minutes.",
        "You have triggered an abuse detection mechanism.",
    ] {
        assert_eq!(
            gh::classify_failure(stderr),
            GhFailure::SecondaryRateLimit,
            "{stderr}"
        );
    }
    for stderr in [
        "HTTP 401: Bad credentials (https://api.github.com/graphql)\nTry authenticating with:  gh auth login",
        "To get started with GitHub CLI, please run:  gh auth login",
    ] {
        assert_eq!(gh::classify_failure(stderr), GhFailure::Auth, "{stderr}");
    }
    // A missing scope is a 403 too, and must not pause everything.
    for stderr in [
        "HTTP 403: Resource not accessible by integration (https://api.github.com/graphql)",
        "no pull requests found for branch \"x\"",
        "gh: Not Found (HTTP 404)",
    ] {
        assert_eq!(gh::classify_failure(stderr), GhFailure::Other, "{stderr}");
    }
}

#[test]
fn a_spent_quota_pauses_until_its_reset() {
    let now = 1_796_206_342;
    let spent = r#"{ "resources": {
        "core": { "limit": 5000, "remaining": 4806, "reset": 1796207302, "used": 194 },
        "graphql": { "limit": 5000, "remaining": 0, "reset": 1796206987, "used": 5000 },
        "search": { "limit": 30, "remaining": 0, "reset": 1796209999, "used": 30 } } }"#;
    // GraphQL resets in 645 s; search is not a quota raum spends.
    assert_eq!(
        gh::rate_limit_wait(spent, now),
        Some(Duration::from_secs(645 + 5))
    );

    // Quota left everywhere: it was a secondary limit, the fixed pause stands.
    let fine = spent.replace(
        r#""remaining": 0, "reset": 1796206987"#,
        r#""remaining": 9, "reset": 1796206987"#,
    );
    assert_eq!(gh::rate_limit_wait(&fine, now), None);
    // A reset already past, or garbage, is no reason to wait.
    assert_eq!(gh::rate_limit_wait(spent, 1_796_300_000), None);
    assert_eq!(gh::rate_limit_wait("not json", now), None);
    // Never more than an hour.
    let far = r#"{ "resources": { "core": { "remaining": 0, "reset": 1800000000 } } }"#;
    assert_eq!(
        gh::rate_limit_wait(far, now),
        Some(Duration::from_secs(3600))
    );
}
