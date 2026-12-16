//! Fixes followed past their merge (plan 40, P4.4, gap 4): every step ends
//! only on what a beat saw for this fix, and every wait that runs out ends
//! on the developer, never green.

use super::*;
use crate::doppel::duty::engine::{self, Outcome, Seen, pairs_to_check};
use crate::doppel::duty::{POLL_MS, Tell};
use crate::doppel::model::FactState;

const SLUG: &str = "p";
const NOW: u64 = 1_796_000_000_000;
const MINUTE: u64 = 60 * 1000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
const ITEM: &str = "a1b2c3";
const BUILD: &str = "ci:build";
const MERGE: &str = "9f8e7d6c5b4a39281706f5e4d3c2b1a098765432";
const OLDER: &str = "0123456789abcdef0123456789abcdef01234567";
const LATER: &str = "fedcba9876543210fedcba9876543210fedcba98";
const PR_URL: &str = "https://github.com/o/r/pull/12";

struct Fix {
    _dir: tempfile::TempDir,
    store: DoppelStore,
    ledger: Ledger,
    id: String,
}

fn report(ledger: &mut Ledger, key: &str, summary: &str) {
    ledger.facts.insert(
        key.into(),
        FactState {
            digest: "d".into(),
            first_seen_ms: NOW - DAY,
            since_ms: NOW - DAY,
            summary: summary.into(),
        },
    );
}

fn item(sources: &[&str]) -> DoppelItem {
    DoppelItem {
        id: ITEM.into(),
        title: "Make the build green again".into(),
        status: ItemStatus::Claimed,
        claimed_by: Some("raum-claude-9".into()),
        dispatched: true,
        dispatched_at_ms: NOW,
        fix_branch: Some(format!("doppel/p-{ITEM}")),
        sources: sources.iter().map(|s| (*s).to_string()).collect(),
        ..DoppelItem::default()
    }
}

/// A fix started at NOW on an item about `sources`, each still reported.
fn started(sources: &[&str]) -> Fix {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let mut ledger = Ledger::default();
    for key in sources {
        report(&mut ledger, key, &format!("{key} is failing"));
    }
    ledger.items.push(item(sources));
    let Opened::New(duty) = open_fix(&store, SLUG, &ledger, ITEM, NOW).unwrap() else {
        panic!("a new fix duty");
    };
    Fix {
        _dir: dir,
        store,
        ledger,
        id: duty.id,
    }
}

impl Fix {
    fn duty(&self) -> Duty {
        self.store
            .duties(SLUG, DutyFilter::All)
            .into_iter()
            .find(|d| d.id == self.id)
            .unwrap()
    }

    fn pr(&mut self, state: &str, checks: &str, merge_sha: Option<&str>) {
        self.ledger.items[0].pr = Some(FixPr {
            number: 12,
            url: PR_URL.into(),
            state: state.into(),
            checks: checks.into(),
            merge_sha: merge_sha.map(str::to_string),
            head_sha: Some(LATER.into()),
            ..FixPr::default()
        });
    }

    fn beat(&self, seen: &Seen) -> Vec<Tell> {
        engine::advance(&self.store, SLUG, &self.ledger, seen).unwrap()
    }

    /// Merged at MERGE, seen at NOW + POLL: on to `main_ci`.
    fn merged(&mut self) -> u64 {
        self.pr("merged", "green", Some(MERGE));
        let at = NOW + POLL_MS;
        self.beat(&at_time(at));
        assert_eq!(self.duty().step, STEP_MAIN_CI);
        at
    }

    /// `merged`, then every push workflow green at MERGE: on to `deploy`.
    fn main_green(&mut self) -> u64 {
        let at = self.merged() + POLL_MS;
        self.beat(&main_ci(at, vec![run("CI", MERGE, "success", "push")]));
        assert_eq!(self.duty().step, STEP_DEPLOY);
        at
    }

    /// `main_green`, then deployed to production: on to `symptom`.
    fn deployed(&mut self) -> u64 {
        let at = self.main_green() + POLL_MS;
        self.beat(&deploys(
            at,
            vec![deployment("production", MERGE, "main", "success")],
        ));
        assert_eq!(self.duty().step, STEP_SYMPTOM);
        at
    }
}

fn at_time(at: u64) -> Seen {
    Seen {
        now_ms: at,
        ..Seen::default()
    }
}

fn run(workflow: &str, head: &str, conclusion: &str, event: &str) -> CiRun {
    CiRun {
        workflow: workflow.into(),
        head_sha: head.into(),
        status: if conclusion.is_empty() {
            "in_progress"
        } else {
            "completed"
        }
        .into(),
        conclusion: conclusion.into(),
        url: format!("https://github.com/o/r/actions/runs/{workflow}"),
        event: event.into(),
    }
}

/// A beat that read main's runs.
fn main_ci(at: u64, runs: Vec<CiRun>) -> Seen {
    let mut seen = at_time(at);
    seen.default_branch = Some("main".into());
    seen.ci.insert("main".into(), Look::Seen(runs));
    seen
}

fn deployment(environment: &str, sha: &str, from: &str, state: &str) -> Deployed {
    Deployed {
        environment: environment.into(),
        sha: sha.into(),
        ref_name: from.into(),
        state: state.into(),
        url: format!("https://deploy.example/{environment}"),
    }
}

/// A beat that read the deployments.
fn deploys(at: u64, deployed: Vec<Deployed>) -> Seen {
    let mut seen = at_time(at);
    seen.default_branch = Some("main".into());
    seen.deployments = Look::Seen(deployed);
    seen
}

fn answer(at: u64, key: &str, answered_at: u64, failing: bool) -> Seen {
    let mut seen = at_time(at);
    seen.outcomes.insert(
        key.into(),
        Outcome {
            at_ms: answered_at,
            failing,
        },
    );
    seen
}

fn live_fixes(store: &DoppelStore) -> Vec<Duty> {
    store
        .duties(SLUG, DutyFilter::Live)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Fix)
        .collect()
}

#[test]
fn fix_duty_opens_once_per_dispatch() {
    let mut fix = started(&[BUILD]);
    // A source no longer reported is not owed.
    fix.ledger.items[0].sources.push("ci:lint".into());
    let first = fix.duty();
    assert_eq!(first.subject, fix_subject(ITEM, NOW));
    assert_eq!(first.step, STEP_PR);
    assert_eq!(first.state, DutyState::Open);
    assert_eq!(first.next_actor, Actor::Agent);
    assert_eq!(first.title, "Fix: Make the build green again");
    assert_eq!(first.anchor.keys, [BUILD]);
    assert_eq!(first.item_id.as_deref(), Some(ITEM));
    assert_eq!(first.origin, Origin::DeveloperClick);

    // The same dispatch again: the same duty.
    let again = open_fix(&fix.store, SLUG, &fix.ledger, ITEM, NOW + 5).unwrap();
    assert!(matches!(again, Opened::Existing(d) if d.id == fix.id));

    // A new attempt: a new duty, and the old one is no longer followed.
    fix.ledger.items[0].dispatched_at_ms = NOW + HOUR;
    fix.ledger.items[0].dispatch_auto = true;
    let Opened::New(second) = open_fix(&fix.store, SLUG, &fix.ledger, ITEM, NOW + HOUR).unwrap()
    else {
        panic!("a new duty for the new dispatch");
    };
    assert_eq!(second.origin, Origin::ObservedByCode);
    assert_eq!(live_fixes(&fix.store).len(), 1);
    let old = fix.duty();
    assert_eq!(old.state, DutyState::Dropped);
    assert_eq!(
        old.result.as_deref(),
        Some("A newer fix for this replaced it.")
    );

    // Nothing dispatched, or no such card: nothing opened.
    let mut idle = fix.ledger.clone();
    idle.items[0].dispatched = false;
    assert!(matches!(
        open_fix(&fix.store, SLUG, &idle, ITEM, NOW + 2 * HOUR).unwrap(),
        Opened::Refused(_)
    ));
    assert!(matches!(
        open_fix(&fix.store, SLUG, &fix.ledger, "nope", NOW).unwrap(),
        Opened::Refused(_)
    ));
}

#[test]
fn fix_follows_merge_through_main_ci_to_symptom_gone() {
    let mut fix = started(&[BUILD]);
    // The pull request is open while the session works on it: the agent.
    fix.pr("open", "pending", None);
    let mut at = NOW + POLL_MS;
    fix.beat(&at_time(at));
    let d = fix.duty();
    assert_eq!(
        (d.step.as_str(), d.state, d.next_actor),
        (STEP_REVIEW, DutyState::Waiting, Actor::Agent)
    );
    assert_eq!(d.anchor.pr, Some(12));
    // Its checks went green: the developer reviews it.
    fix.pr("open", "green", None);
    at += POLL_MS;
    fix.beat(&at_time(at));
    assert_eq!(fix.duty().next_actor, Actor::Developer);

    // Merged; main's every push workflow green at the merge; deployed to
    // production; a later beat's complete answer without the report.
    fix.pr("merged", "green", Some(MERGE));
    at += POLL_MS;
    fix.beat(&at_time(at));
    assert_eq!(fix.duty().step, STEP_MAIN_CI);
    assert_eq!(fix.duty().anchor.merge_sha.as_deref(), Some(MERGE));
    at += POLL_MS;
    fix.beat(&main_ci(
        at,
        vec![
            run("CI", MERGE, "success", "push"),
            run("Release", MERGE, "success", "push"),
            run("Nightly", OLDER, "failure", "schedule"),
        ],
    ));
    assert_eq!(fix.duty().step, STEP_DEPLOY);
    at += POLL_MS;
    let mut seen = deploys(
        at,
        vec![
            deployment("production", MERGE, "main", "success"),
            deployment("preview", OLDER, "feature", "failure"),
        ],
    );
    let tells = fix.beat(&seen);
    assert!(tells.is_empty());
    let d = fix.duty();
    assert_eq!(d.step, STEP_SYMPTOM);
    assert_eq!(d.anchor.environments, ["production"]);
    assert_eq!(d.anchor.deployed_at_ms, Some(at));

    // The same beat's answer does not count: only one after the deployment.
    seen.outcomes.insert(
        BUILD.into(),
        Outcome {
            at_ms: at,
            failing: false,
        },
    );
    assert_eq!(step(&d, &fix.ledger, &seen, &BTreeSet::new()), Step::Stay);

    at += POLL_MS;
    let tells = fix.beat(&answer(at, BUILD, at, false));
    assert!(tells.is_empty(), "settling tells nothing");
    let d = fix.duty();
    assert_eq!(d.state, DutyState::Done);
    assert_eq!(
        d.result.as_deref(),
        Some("Fixed: #12 merged, CI passed, deployed to production; the report is gone.")
    );
    assert_eq!(fix.store.duties(SLUG, DutyFilter::All).len(), 1);

    // The same sequence without the last answer ends on the developer.
    let mut quiet = started(&[BUILD]);
    let since = quiet.deployed();
    let tells = quiet.beat(&at_time(since + DAY));
    let d = quiet.duty();
    assert_eq!(d.state, DutyState::Blocked);
    assert_eq!(d.next_actor, Actor::Developer);
    assert_eq!(
        d.result.as_deref(),
        Some("doppel could not check whether “ci:build is failing” is gone.")
    );
    assert_eq!(tells.len(), 1);
}

#[test]
fn main_ci_needs_every_workflow() {
    let mut fix = started(&[BUILD]);
    let since = fix.merged();
    let runs = vec![
        run("CI", MERGE, "success", "push"),
        run("Release", OLDER, "success", "push"),
    ];
    // Release ran only before the merge: asked about, not known to include
    // it, so it is not seen yet.
    let seen = main_ci(since + POLL_MS, runs.clone());
    assert_eq!(
        pairs_to_check(&fix.store, SLUG, &seen),
        [(MERGE.to_string(), OLDER.to_string())]
    );
    fix.beat(&seen);
    let d = fix.duty();
    assert_eq!(d.step, STEP_MAIN_CI);
    assert_eq!(d.state, DutyState::Open);

    // A day later: on the developer, never on to deploy.
    let tells = fix.beat(&main_ci(since + DAY, runs));
    let d = fix.duty();
    assert_eq!(d.step, STEP_MAIN_CI);
    assert_eq!(d.state, DutyState::Blocked);
    assert_eq!(
        d.result.as_deref(),
        Some("#12 merged, but CI on main was not seen for Release.")
    );
    assert_eq!(tells.len(), 1);

    // A later run that includes the merge settles the step after all.
    let mut seen = main_ci(
        since + DAY + POLL_MS,
        vec![
            run("Release", LATER, "success", "push"),
            run("CI", MERGE, "success", "push"),
        ],
    );
    seen.contains
        .insert((MERGE.to_string(), LATER.to_string()), true);
    fix.beat(&seen);
    let d = fix.duty();
    assert_eq!((d.step.as_str(), d.state), (STEP_DEPLOY, DutyState::Open));
    assert!(d.result.is_none());
}

#[test]
fn main_ci_red_blocks_and_tells_once() {
    let mut fix = started(&[BUILD]);
    let since = fix.merged();
    let runs = vec![
        run("CI", MERGE, "failure", "push"),
        run("Release", MERGE, "success", "push"),
    ];
    let tells = fix.beat(&main_ci(since + POLL_MS, runs.clone()));
    let d = fix.duty();
    assert_eq!(d.state, DutyState::Blocked);
    assert_eq!(
        d.result.as_deref(),
        Some("#12 merged, but CI on main failed: CI.")
    );
    assert_eq!(d.link(), Some("https://github.com/o/r/actions/runs/CI"));
    assert_eq!(tells.len(), 1);
    assert!(fix.beat(&main_ci(since + 2 * POLL_MS, runs)).is_empty());
}

#[test]
fn main_ci_without_push_workflows_says_so() {
    let mut fix = started(&[BUILD]);
    let since = fix.merged();
    fix.beat(&main_ci(
        since + POLL_MS,
        vec![run("Nightly", MERGE, "success", "schedule")],
    ));
    let d = fix.duty();
    assert_eq!(d.step, STEP_DEPLOY);
    assert_eq!(d.evidence.last().unwrap().text, "main has no CI.");
    let at = since + 2 * POLL_MS;
    fix.beat(&deploys(at, Vec::new()));
    fix.beat(&answer(at + POLL_MS, BUILD, at + POLL_MS, false));
    assert_eq!(
        fix.duty().result.as_deref(),
        Some("Fixed: #12 merged, main has no CI; the report is gone.")
    );
}

#[test]
fn missing_merge_sha_asks_then_blocks() {
    let mut fix = started(&[BUILD]);
    fix.pr("merged", "green", None);
    let mut reads = Reads::default();
    super::reads(&fix.duty(), &fix.ledger, &mut reads);
    assert_eq!(reads.merge_commits, BTreeSet::from([12]));

    // Not answered: it waits in `merged`, never skips ahead.
    let at = NOW + POLL_MS;
    fix.beat(&at_time(at));
    let d = fix.duty();
    assert_eq!(d.step, STEP_MERGED);
    let mut reads = Reads::default();
    super::reads(&d, &fix.ledger, &mut reads);
    assert_eq!(reads.merge_commits, BTreeSet::from([12]));
    let mut unanswered = at_time(at + POLL_MS);
    unanswered.merge_commits.insert(12, None);
    fix.beat(&unanswered);
    assert_eq!(fix.duty().step, STEP_MERGED);
    assert_eq!(fix.duty().attempts, 1);

    // A day after it was merged: on the developer, still in `merged`.
    let tells = fix.beat(&at_time(at + DAY + DAY));
    let d = fix.duty();
    assert_eq!(
        (d.step.as_str(), d.state),
        (STEP_MERGED, DutyState::Blocked)
    );
    assert_eq!(
        d.result.as_deref(),
        Some("doppel could not see a result: GitHub did not say which commit merged #12.")
    );
    assert_eq!(tells.len(), 1);

    // An answer moves it on.
    let mut answered = at_time(at + 3 * DAY);
    answered.merge_commits.insert(12, Some(MERGE.into()));
    fix.beat(&answered);
    let d = fix.duty();
    assert_eq!(d.step, STEP_MAIN_CI);
    assert_eq!(d.anchor.merge_sha.as_deref(), Some(MERGE));
}

#[test]
fn fix_blocks_when_report_remains_after_merge() {
    let mut fix = started(&[BUILD]);
    let since = fix.deployed();
    let at = since + POLL_MS;
    let tells = fix.beat(&answer(at, BUILD, at, true));
    let d = fix.duty();
    assert_eq!(d.state, DutyState::Blocked);
    assert_eq!(
        d.result.as_deref(),
        Some("#12 merged, but “ci:build is failing” is still reported.")
    );
    assert_eq!(tells.len(), 1);
    assert!(
        fix.beat(&answer(at + POLL_MS, BUILD, at + POLL_MS, true))
            .is_empty(),
        "told once"
    );
}

#[test]
fn fix_waits_for_deployment_to_each_owed_environment() {
    let mut fix = started(&[BUILD]);
    let since = fix.main_green();
    // Production and staging deploy from main; staging has not got it yet.
    let at = since + POLL_MS;
    fix.beat(&deploys(
        at,
        vec![
            deployment("production", MERGE, "main", "success"),
            deployment("staging", MERGE, "refs/heads/main", "in_progress"),
        ],
    ));
    let d = fix.duty();
    assert_eq!(d.step, STEP_DEPLOY);
    assert_eq!(
        (d.state, d.next_actor),
        (DutyState::Waiting, Actor::Outside)
    );
    assert_eq!(d.anchor.environments, ["production", "staging"]);
    // Staging alone is not enough either way round: both are.
    fix.beat(&deploys(
        at + POLL_MS,
        vec![
            deployment("production", MERGE, "main", "success"),
            deployment("staging", MERGE, "main", "success"),
        ],
    ));
    let d = fix.duty();
    assert_eq!(d.step, STEP_SYMPTOM);
    assert_eq!(
        d.evidence.last().unwrap().text,
        "Deployed to production and staging."
    );
}

#[test]
fn deploy_to_other_environment_does_not_count() {
    let mut fix = started(&[BUILD, "deployments:production"]);
    let since = fix.main_green();
    let preview = vec![
        deployment("preview", MERGE, &format!("doppel/p-{ITEM}"), "success"),
        deployment("production", OLDER, "release", "success"),
    ];
    fix.beat(&deploys(since + POLL_MS, preview.clone()));
    let d = fix.duty();
    assert_eq!(d.step, STEP_DEPLOY);
    assert_eq!(d.state, DutyState::Waiting);
    assert_eq!(d.anchor.environments, ["production"], "owed by the report");
    // Three days later it is on the developer, not deployed.
    fix.beat(&deploys(since + 3 * DAY, preview));
    let d = fix.duty();
    assert_eq!(
        (d.step.as_str(), d.state),
        (STEP_DEPLOY, DutyState::Blocked)
    );
    assert_eq!(
        d.result.as_deref(),
        Some("#12 merged, but no deployment of it to production was seen.")
    );
}

#[test]
fn deploy_of_older_sha_does_not_count() {
    let mut fix = started(&[BUILD]);
    let since = fix.main_green();
    let mut seen = deploys(
        since + POLL_MS,
        vec![deployment("production", OLDER, "main", "success")],
    );
    assert_eq!(
        pairs_to_check(&fix.store, SLUG, &seen),
        [(MERGE.to_string(), OLDER.to_string())]
    );
    seen.contains
        .insert((MERGE.to_string(), OLDER.to_string()), false);
    fix.beat(&seen);
    let d = fix.duty();
    assert_eq!(d.step, STEP_DEPLOY);
    assert!(d.anchor.deployed_at_ms.is_none());
    // A later commit that includes the merge does count.
    let mut later = deploys(
        since + 2 * POLL_MS,
        vec![deployment("production", LATER, "main", "success")],
    );
    later
        .contains
        .insert((MERGE.to_string(), LATER.to_string()), true);
    fix.beat(&later);
    assert_eq!(fix.duty().step, STEP_SYMPTOM);
}

#[test]
fn fix_blocks_on_failed_deployment() {
    let mut fix = started(&[BUILD]);
    let since = fix.main_green();
    let tells = fix.beat(&deploys(
        since + POLL_MS,
        vec![deployment("production", MERGE, "main", "failure")],
    ));
    let d = fix.duty();
    assert_eq!(d.state, DutyState::Blocked);
    assert_eq!(
        d.result.as_deref(),
        Some("#12 merged, but the deployment to production failed.")
    );
    assert_eq!(d.link(), Some("https://deploy.example/production"));
    assert_eq!(tells.len(), 1);
}

#[test]
fn timeout_blocks_not_advances() {
    // No main CI at the merge.
    let mut ci = started(&[BUILD]);
    let since = ci.merged();
    ci.beat(&main_ci(
        since + DAY,
        vec![run("CI", OLDER, "success", "push")],
    ));
    // No deployment of it.
    let mut deploy = started(&[BUILD]);
    let since = deploy.main_green();
    deploy.beat(&deploys(
        since + 3 * DAY,
        vec![deployment("production", OLDER, "main", "success")],
    ));
    // No answer on the report.
    let mut symptom = started(&[BUILD]);
    let since = symptom.deployed();
    symptom.beat(&at_time(since + DAY));
    for (fix, step) in [
        (&ci, STEP_MAIN_CI),
        (&deploy, STEP_DEPLOY),
        (&symptom, STEP_SYMPTOM),
    ] {
        let d = fix.duty();
        assert_eq!(
            (d.step.as_str(), d.state, d.next_actor),
            (step, DutyState::Blocked, Actor::Developer)
        );
    }
    // Blind for a day ends blocked as well.
    let mut blind = started(&[BUILD]);
    let since = blind.merged();
    let mut seen = at_time(since + DAY);
    seen.default_branch = Some("main".into());
    seen.ci
        .insert("main".into(), Look::Blind("gh is not signed in".into()));
    blind.beat(&seen);
    let d = blind.duty();
    assert_eq!(d.state, DutyState::Blocked);
    assert_ne!(d.state, DutyState::Done);
}

#[test]
fn symptom_check_must_follow_deployment() {
    let mut fix = started(&[BUILD]);
    let since = fix.deployed();
    // A passing answer from before the step began does not count.
    fix.beat(&answer(since + POLL_MS, BUILD, since - MINUTE, false));
    fix.beat(&answer(since + 2 * POLL_MS, BUILD, since, false));
    let d = fix.duty();
    assert_eq!(d.step, STEP_SYMPTOM);
    assert!(d.anchor.confirmed.is_empty());
    assert!(d.state.is_live());
    // One after it does.
    let at = since + 3 * POLL_MS;
    fix.beat(&answer(at, BUILD, at, false));
    assert_eq!(fix.duty().state, DutyState::Done);
}

#[test]
fn fix_without_deployments_skips_deploy_step() {
    let mut fix = started(&[BUILD]);
    let since = fix.main_green();
    // Something deploys, but not from main, and the fix was not about it.
    fix.beat(&deploys(
        since + POLL_MS,
        vec![deployment("preview", MERGE, "feature", "success")],
    ));
    let d = fix.duty();
    assert_eq!(d.step, STEP_SYMPTOM);
    assert_eq!(
        d.evidence.last().unwrap().text,
        "Nothing deploys from main."
    );
    assert!(d.anchor.environments.is_empty());
    let at = since + 2 * POLL_MS;
    fix.beat(&answer(at, BUILD, at, false));
    assert_eq!(
        fix.duty().result.as_deref(),
        Some("Fixed: #12 merged, CI passed; the report is gone.")
    );
}

#[test]
fn fix_without_reports_is_done_once_deployed() {
    let mut fix = started(&[]);
    let since = fix.deployed();
    fix.beat(&at_time(since + POLL_MS));
    assert_eq!(
        fix.duty().result.as_deref(),
        Some("#12 merged, CI passed, deployed to production.")
    );
}

#[test]
fn fix_dropped_when_pr_closed_unmerged() {
    let mut fix = started(&[BUILD]);
    fix.pr("open", "red", None);
    fix.beat(&at_time(NOW + POLL_MS));
    fix.pr("closed", "red", None);
    let tells = fix.beat(&at_time(NOW + 2 * POLL_MS));
    let d = fix.duty();
    assert_eq!(d.state, DutyState::Dropped);
    assert_eq!(
        d.result.as_deref(),
        Some("The pull request was closed without merging.")
    );
    assert_eq!(d.link(), Some(PR_URL));
    assert!(tells.is_empty());
}

#[test]
fn fix_dropped_when_session_ends_without_pr() {
    let mut fix = started(&[BUILD]);
    // The session finished; a pull request may still be found.
    fix.ledger.items[0].status = ItemStatus::Landed;
    fix.beat(&at_time(NOW + POLL_MS));
    assert_eq!(fix.duty().state, DutyState::Open);
    // Its push held for the developer: not ended.
    fix.ledger.items[0].status = ItemStatus::Open;
    let held = BTreeSet::from([ITEM.to_string()]);
    assert_eq!(
        step(&fix.duty(), &fix.ledger, &at_time(NOW), &held),
        Step::Stay
    );
    // The card is back without one.
    fix.beat(&at_time(NOW + 2 * POLL_MS));
    let d = fix.duty();
    assert_eq!(d.state, DutyState::Dropped);
    assert_eq!(
        d.result.as_deref(),
        Some("The fix session ended without a pull request.")
    );
}

#[test]
fn held_reads_publish_duties_only_while_live() {
    let publish = |state| Duty {
        kind: DutyKind::Other,
        subject: format!("publish:{ITEM}@{MERGE}"),
        state,
        ..Duty::default()
    };
    let verify = Duty {
        kind: DutyKind::Verify,
        subject: "verify:/w@x#cargo test".into(),
        state: DutyState::Open,
        ..Duty::default()
    };
    assert_eq!(
        held(&[publish(DutyState::Waiting), verify]),
        BTreeSet::from([ITEM.to_string()])
    );
    assert!(held(&[publish(DutyState::Done)]).is_empty());
}

#[test]
fn reads_and_pairs_follow_the_step() {
    let mut fix = started(&[BUILD]);
    let mut reads = Reads::default();
    super::reads(&fix.duty(), &fix.ledger, &mut reads);
    assert!(reads.is_empty(), "the pull request is the service's read");

    fix.merged();
    let d = fix.duty();
    let mut reads = Reads::default();
    super::reads(&d, &fix.ledger, &mut reads);
    assert!(reads.default_branch && !reads.deployments);
    // Newest first; per workflow down to its run at the merge.
    let seen = main_ci(
        NOW,
        vec![
            run("CI", LATER, "", "push"),
            run("CI", MERGE, "success", "push"),
            run("CI", OLDER, "success", "push"),
        ],
    );
    assert_eq!(pairs(&d, &seen), [(MERGE.to_string(), LATER.to_string())]);

    let mut d = d;
    d.step = STEP_DEPLOY.into();
    let mut reads = Reads::default();
    super::reads(&d, &fix.ledger, &mut reads);
    assert!(reads.default_branch && reads.deployments);
    let seen = deploys(
        NOW,
        vec![
            deployment("production", OLDER, "main", "success"),
            deployment("staging", MERGE, "main", "success"),
        ],
    );
    assert_eq!(pairs(&d, &seen), [(MERGE.to_string(), OLDER.to_string())]);
    d.state = DutyState::Done;
    assert!(pairs(&d, &seen).is_empty());
}

#[test]
fn old_fix_pr_body_loads_without_new_fields() {
    let old: FixPr = serde_json::from_str(
        r#"{"number":12,"url":"https://github.com/o/r/pull/12","state":"open","checks":"green"}"#,
    )
    .unwrap();
    assert_eq!(old.number, 12);
    assert!(old.merge_sha.is_none() && old.head_sha.is_none());
    let json = serde_json::to_value(&old).unwrap();
    assert!(json.get("mergeSha").is_none() && json.get("headSha").is_none());
    let new = FixPr {
        merge_sha: Some(MERGE.into()),
        ..old
    };
    let json = serde_json::to_value(&new).unwrap();
    assert_eq!(json["mergeSha"], MERGE);
    assert_eq!(serde_json::from_value::<FixPr>(json).unwrap(), new);
}
