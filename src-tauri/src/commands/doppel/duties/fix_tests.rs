//! The fix duties' reads and their start (plan 40, P4.4): the pull request
//! list gives the merge commit and head, a deployment its commit and ref,
//! and a started fix opens its duty.

use raum_core::agent::AgentKind;
use raum_core::doppel::duty::fix::STEP_PR;
use raum_core::doppel::origin::Origin;
use raum_core::doppel::{DoppelItem, DutyFilter, DutyKind, DutyState, ItemStatus};
use serde_json::json;

use super::fix::{deployed, merge_commit_of};
use crate::commands::doppel::dispatch::{
    DoppelFixStarted, FixOrigin, StartedFix, record_fix_started,
};
use crate::commands::doppel::service::DoppelService;
use crate::commands::doppel::watch::parse_fix_prs;

const MERGE: &str = "9f8e7d6c5b4a39281706f5e4d3c2b1a098765432";
const HEAD: &str = "a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0";

#[test]
fn parse_fix_prs_reads_merge_commit_and_head() {
    let json = json!([
        {
            "number": 12,
            "url": "https://github.com/o/r/pull/12",
            "state": "MERGED",
            "headRefName": "doppel/p-a1b2c3",
            "headRefOid": HEAD,
            "mergeCommit": { "oid": MERGE },
            "statusCheckRollup": []
        },
        {
            "number": 13,
            "url": "https://github.com/o/r/pull/13",
            "state": "OPEN",
            "headRefName": "doppel/p-d4e5f6",
            "headRefOid": HEAD,
            "mergeCommit": null,
            "statusCheckRollup": []
        }
    ]);
    let prs = parse_fix_prs(&json, &[]);
    assert_eq!(prs.len(), 2);
    let (branch, merged) = &prs[0];
    assert_eq!(branch, "doppel/p-a1b2c3");
    assert_eq!(merged.state, "merged");
    assert_eq!(merged.merge_sha.as_deref(), Some(MERGE));
    assert_eq!(merged.head_sha.as_deref(), Some(HEAD));
    let open = &prs[1].1;
    assert!(open.merge_sha.is_none());
    assert_eq!(open.head_sha.as_deref(), Some(HEAD));
}

#[test]
fn merge_commit_reads_the_oid_or_nothing() {
    assert_eq!(
        merge_commit_of(&json!({ "mergeCommit": { "oid": MERGE } })).as_deref(),
        Some(MERGE)
    );
    assert_eq!(merge_commit_of(&json!({ "mergeCommit": null })), None);
    assert_eq!(
        merge_commit_of(&json!({ "mergeCommit": { "oid": "" } })),
        None
    );
}

#[test]
fn deployed_carries_commit_ref_and_newest_status() {
    let list = json!([
        { "id": 7, "environment": "production", "sha": MERGE, "ref": "main" },
        { "id": 6, "environment": "production", "sha": HEAD, "ref": "main" }
    ]);
    let statuses = json!([
        { "state": "success", "log_url": "", "target_url": "https://deploy.example/7" },
        { "state": "in_progress" }
    ]);
    let d = deployed(&list, "production", 7, &statuses);
    assert_eq!(d.environment, "production");
    assert_eq!(d.sha, MERGE);
    assert_eq!(d.ref_name, "main");
    assert_eq!(d.state, "success");
    assert_eq!(d.url, "https://deploy.example/7");
    // No status yet: pending, never success.
    let d = deployed(&list, "production", 7, &json!([]));
    assert_eq!(d.state, "pending");
    assert!(d.url.is_empty());
    // A failed one, as GitHub writes it.
    let d = deployed(&list, "production", 6, &json!([{ "state": "FAILURE" }]));
    assert_eq!((d.sha.as_str(), d.state.as_str()), (HEAD, "failure"));
}

#[test]
fn a_started_fix_opens_its_duty() {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    svc.mutate("p", |ledger, now| {
        ledger.items.push(DoppelItem {
            id: "a1b2c3".into(),
            title: "Make the build green again".into(),
            status: ItemStatus::Open,
            created_at_ms: now,
            ..DoppelItem::default()
        });
        true
    });
    let started = StartedFix {
        started: DoppelFixStarted {
            session_id: "raum-codex-9".into(),
            worktree_path: "/w/fix".into(),
            branch: "doppel/p-a1b2c3".into(),
        },
        harness: AgentKind::Codex,
        destination: None,
        snapshot: None,
    };
    assert!(record_fix_started(
        &svc,
        "p",
        "a1b2c3",
        &started,
        FixOrigin::User,
    ));
    let duties = svc.store().duties("p", DutyFilter::All);
    assert_eq!(duties.len(), 1);
    let duty = &duties[0];
    assert_eq!(duty.kind, DutyKind::Fix);
    assert_eq!(duty.state, DutyState::Open);
    assert_eq!(duty.step, STEP_PR);
    assert_eq!(duty.item_id.as_deref(), Some("a1b2c3"));
    assert_eq!(duty.origin, Origin::DeveloperClick);
    assert_eq!(
        duty.evidence[0].text,
        "A fix session started on doppel/p-a1b2c3."
    );

    // No such card: nothing recorded, nothing opened.
    assert!(!record_fix_started(
        &svc,
        "p",
        "nope",
        &started,
        FixOrigin::Auto,
    ));
    assert_eq!(svc.store().duties("p", DutyFilter::All).len(), 1);
}
