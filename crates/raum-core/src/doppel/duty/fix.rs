//! A fix doppel started, followed past its merge: the default branch's
//! workflows at the merge commit, a deployment of it to each environment it
//! is owed to, then a fresh check that the report is gone.
//!
//! Opened when the fix session starts ([`open_fix`]), once per dispatch.
//! Each step moves on only on what a beat saw for this fix: the pull request
//! merged with a known merge commit; every push workflow of the default
//! branch finished green at that commit or one that includes it; a
//! successful deployment of it to every environment that deploys from there
//! (or that the fix was about); then a watch answer after that, saying the
//! report is gone. Whatever is not seen in time ends on the developer,
//! never green.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use super::engine::{CiRun, Deployed, Look, Reads, Seen};
use super::verify::includes;
use super::{
    Actor, Anchor, DEPLOY_WAIT_MS, Duty, DutyKind, DutyState, Evidence, EvidenceSource, GIVE_UP_MS,
    NewDuty, Opened, Step, fix_subject,
};
use crate::doppel::WATCH_DEPLOYMENTS;
use crate::doppel::model::{DoppelItem, FixPr, ItemStatus, Ledger};
use crate::doppel::origin::Origin;
use crate::doppel::secrets::redact_text;
use crate::doppel::store::{DoppelStore, DutyFilter};
use crate::store::StoreError;

#[cfg(test)]
mod tests;

/// The fix session is at work; no pull request yet.
pub const STEP_PR: &str = "pr";
/// Its pull request is open.
pub const STEP_REVIEW: &str = "review";
/// Merged, but which commit merged it is not known yet.
pub const STEP_MERGED: &str = "merged";
/// The default branch's push workflows at the merge commit.
pub const STEP_MAIN_CI: &str = "main_ci";
/// A deployment of the merge commit to each owed environment.
pub const STEP_DEPLOY: &str = "deploy";
/// A watch answer, after the deployment, that the report is gone.
pub const STEP_SYMPTOM: &str = "symptom";

/// `(merge commit, other commit)` pairs asked per duty and beat.
const MAX_PAIRS_PER_DUTY: usize = 12;
/// Characters of a title or a report's summary kept in a line.
const MAX_LINE: usize = 120;

/// What a fix duty keeps between steps (its `detail`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct FixDetail {
    /// The default branch the merge was followed on.
    #[serde(skip_serializing_if = "String::is_empty")]
    branch: String,
    /// The default branch has no push workflow: no CI was owed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    no_ci: bool,
    /// `anchor.environments` is decided.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    owed_known: bool,
}

impl FixDetail {
    fn of(duty: &Duty) -> Self {
        serde_json::from_value(duty.detail.clone()).unwrap_or_default()
    }

    fn write(&self, duty: &mut Duty) {
        duty.detail = serde_json::to_value(self).unwrap_or_default();
    }
}

// ---- opening ---------------------------------------------------------------

/// Open the fix duty for the dispatch the item records, right after its
/// session started: subject [`fix_subject`], step `pr`, the agent acts,
/// `anchor.keys` the item's reports that are still failing, origin the
/// developer's click or doppel's own start. The same dispatch again is the
/// same duty ([`Opened::Existing`]). A live fix duty of an earlier dispatch
/// of the same item is dropped: one fix of an item is followed at a time.
pub fn open_fix(
    store: &DoppelStore,
    slug: &str,
    ledger: &Ledger,
    item_id: &str,
    now_ms: u64,
) -> Result<Opened, StoreError> {
    let Some(item) = ledger.items.iter().find(|i| i.id == item_id) else {
        return Ok(Opened::Refused("no such item"));
    };
    if !item.dispatched || item.dispatched_at_ms == 0 {
        return Ok(Opened::Refused("no fix was started on it"));
    }
    let opened = store.open_duty(slug, new_fix(item, ledger), now_ms)?;
    if let Opened::New(duty) = &opened {
        let older: Vec<Duty> = store
            .duties(slug, DutyFilter::Live)
            .into_iter()
            .filter(|d| {
                d.kind == DutyKind::Fix && d.id != duty.id && d.item_id.as_deref() == Some(item_id)
            })
            .collect();
        for d in older {
            store.update_duty(slug, &d.id, now_ms, |d| {
                *d = dropped(d, now_ms, "A newer fix for this replaced it.", None);
                true
            })?;
        }
    }
    Ok(opened)
}

fn new_fix(item: &DoppelItem, ledger: &Ledger) -> NewDuty {
    let branch = item.fix_branch.as_deref().unwrap_or_default();
    NewDuty {
        kind: DutyKind::Fix,
        subject: fix_subject(&item.id, item.dispatched_at_ms),
        title: format!("Fix: {}", line(&item.title)),
        state: DutyState::Open,
        next_actor: Actor::Agent,
        step: STEP_PR.to_string(),
        anchor: Anchor {
            keys: item
                .sources
                .iter()
                .filter(|k| ledger.still_reported(k))
                .cloned()
                .collect(),
            ..Anchor::default()
        },
        evidence: vec![Evidence {
            source: EvidenceSource::Code,
            at_ms: item.dispatched_at_ms,
            text: if branch.is_empty() {
                "A fix session started.".to_string()
            } else {
                format!("A fix session started on {}.", line(branch))
            },
            ..Evidence::default()
        }],
        item_id: Some(item.id.clone()),
        origin: if item.dispatch_auto {
            Origin::ObservedByCode
        } else {
            Origin::DeveloperClick
        },
        ..NewDuty::default()
    }
}

// ---- what a beat reads ------------------------------------------------------

/// What a fix duty needs read this beat: a merged pull request's merge
/// commit when its item lacks it; the default branch and its runs at
/// `main_ci`; those and the deployments at `deploy`. The pull request
/// itself is read by the service's fix lookup, before the duties.
pub fn reads(duty: &Duty, ledger: &Ledger, reads: &mut Reads) {
    if !duty.state.is_live() {
        return;
    }
    match duty.step.as_str() {
        STEP_PR | STEP_REVIEW | STEP_MERGED => {
            let unknown = item_of(duty, ledger)
                .and_then(|i| i.pr.as_ref())
                .filter(|pr| pr.state == "merged" && merge_sha(pr).is_none())
                .map(|pr| pr.number)
                .or(duty.anchor.pr.filter(|_| duty.step == STEP_MERGED));
            if let Some(number) = unknown {
                reads.merge_commits.insert(number);
            }
        }
        STEP_MAIN_CI => reads.default_branch = true,
        STEP_DEPLOY => {
            reads.default_branch = true;
            reads.deployments = true;
        }
        _ => {}
    }
}

/// The `(merge commit, commit)` pairs whose ancestry a live fix duty needs:
/// at `main_ci` the default branch's runs, newest first and per workflow
/// only down to its run at the merge commit (an older run cannot include
/// it); at `deploy` the deployed commits.
#[must_use]
pub fn pairs(duty: &Duty, seen: &Seen) -> Vec<(String, String)> {
    let Some(sha) = duty
        .anchor
        .merge_sha
        .as_deref()
        .filter(|_| duty.state.is_live())
    else {
        return Vec::new();
    };
    let mut heads: Vec<String> = Vec::new();
    let mut add = |head: &str| {
        if !head.is_empty() && head != sha && !heads.iter().any(|h| h == head) {
            heads.push(head.to_string());
        }
    };
    match duty.step.as_str() {
        STEP_MAIN_CI => {
            if let Some(Look::Seen(runs)) = seen
                .default_branch
                .as_ref()
                .and_then(|branch| seen.ci.get(branch))
            {
                let mut reached: Vec<&str> = Vec::new();
                for run in runs {
                    if reached.contains(&run.workflow.as_str()) {
                        continue;
                    }
                    if run.head_sha == sha {
                        reached.push(&run.workflow);
                    } else {
                        add(&run.head_sha);
                    }
                }
            }
        }
        STEP_DEPLOY => {
            if let Look::Seen(deployed) = &seen.deployments {
                for d in deployed {
                    add(&d.sha);
                }
            }
        }
        _ => {}
    }
    heads
        .into_iter()
        .take(MAX_PAIRS_PER_DUTY)
        .map(|h| (sha.to_string(), h))
        .collect()
}

/// The items whose push a live `publish` duty holds for the developer (the
/// learning plan's kind: subject `publish:<item id>@<commit>`). A fix whose
/// push is held has not ended without a pull request.
#[must_use]
pub fn held(duties: &[Duty]) -> BTreeSet<String> {
    duties
        .iter()
        .filter(|d| d.state.is_live())
        .filter_map(|d| d.subject.strip_prefix("publish:"))
        .filter_map(|rest| rest.split('@').next())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

// ---- the step ---------------------------------------------------------------

/// One fix duty's step. `held`: [`held`] of the project's duties.
///
/// | step | seen | next |
/// |---|---|---|
/// | `pr`, `review` | the pull request open | `review`, waiting on the developer (checks green), the agent (its session still at work) or the developer |
/// | `pr`, `review` | closed unmerged | dropped |
/// | `pr` | no pull request, the session ended, no push held | dropped |
/// | `pr`, `review`, `merged` | merged at a known commit | `main_ci` |
/// | `pr`, `review` | merged, commit unknown | `merged`, then blind (blocked after a day) |
/// | `main_ci` | every push workflow green at the commit | `deploy` (none: "has no CI") |
/// | `main_ci` | one red; not all seen in a day | blocked |
/// | `deploy` | every owed environment deployed it | `symptom` (none owed: "Nothing deploys") |
/// | `deploy` | a failed deployment; one missing after three days | blocked |
/// | `symptom` | each report answered passing after the step began | done |
/// | `symptom` | one answered failing; not answered in a day | blocked |
#[must_use]
pub fn step(duty: &Duty, ledger: &Ledger, seen: &Seen, held: &BTreeSet<String>) -> Step {
    match duty.step.as_str() {
        STEP_PR | STEP_REVIEW => pr_step(duty, ledger, seen, held),
        STEP_MERGED => merged_step(duty, ledger, seen),
        STEP_MAIN_CI => main_ci_step(duty, seen),
        STEP_DEPLOY => deploy_step(duty, seen),
        STEP_SYMPTOM => symptom_step(duty, ledger, seen),
        _ => Step::Stay,
    }
}

fn pr_step(duty: &Duty, ledger: &Ledger, seen: &Seen, held: &BTreeSet<String>) -> Step {
    let now = seen.now_ms;
    let Some(item) = item_of(duty, ledger) else {
        return Step::To(Box::new(dropped(
            duty,
            now,
            "The card behind this fix is gone.",
            None,
        )));
    };
    if dispatched_at(duty).is_some_and(|at| at != item.dispatched_at_ms) {
        return Step::To(Box::new(dropped(
            duty,
            now,
            "A newer fix for this replaced it.",
            None,
        )));
    }
    match item.pr.as_ref() {
        Some(pr) if pr.state == "merged" => merged(duty, pr, seen),
        Some(pr) if pr.state == "closed" => Step::To(Box::new(dropped(
            duty,
            now,
            "The pull request was closed without merging.",
            link(&pr.url),
        ))),
        Some(pr) => in_review(duty, item, pr, now),
        None => {
            let ended = !item.dispatched
                || matches!(item.status, ItemStatus::Open)
                || !item.status.is_live();
            if ended && !held.contains(&item.id) {
                Step::To(Box::new(dropped(
                    duty,
                    now,
                    "The fix session ended without a pull request.",
                    None,
                )))
            } else {
                Step::Stay
            }
        }
    }
}

/// Its pull request is open: waiting on the developer when its checks are
/// green, on the agent while the session is at it, else on the developer.
fn in_review(duty: &Duty, item: &DoppelItem, pr: &FixPr, now: u64) -> Step {
    let actor = if pr.checks == "green" || item.status != ItemStatus::Claimed {
        Actor::Developer
    } else {
        Actor::Agent
    };
    let mut d = duty.clone();
    if d.step != STEP_REVIEW || d.anchor.pr != Some(pr.number) {
        d.evidence.push(Evidence {
            source: EvidenceSource::PullRequest,
            revision: pr.head_sha.clone(),
            at_ms: now,
            text: format!("Pull request #{} is open.", pr.number),
            url: link(&pr.url),
            claim: None,
        });
        moved(&mut d, STEP_REVIEW, now);
    }
    d.anchor.pr = Some(pr.number);
    d.state = DutyState::Waiting;
    d.next_actor = actor;
    d.result = None;
    changed(duty, d)
}

fn merged_step(duty: &Duty, ledger: &Ledger, seen: &Seen) -> Step {
    let pr = item_of(duty, ledger)
        .and_then(|i| i.pr.clone())
        .filter(|pr| pr.state == "merged")
        .or_else(|| {
            duty.anchor.pr.map(|number| FixPr {
                number,
                state: "merged".to_string(),
                ..FixPr::default()
            })
        });
    match pr {
        Some(pr) => merged(duty, &pr, seen),
        None => Step::Stay,
    }
}

/// Merged: on to `main_ci` with the merge commit, from the pull request or
/// asked this beat. Without it the step waits in `merged`, blind, and is
/// handed to the developer after a day; it never skips ahead.
fn merged(duty: &Duty, pr: &FixPr, seen: &Seen) -> Step {
    let now = seen.now_ms;
    let sha = merge_sha(pr)
        .map(str::to_string)
        .or_else(|| seen.merge_commits.get(&pr.number).cloned().flatten())
        .filter(|s| !s.trim().is_empty());
    let mut d = duty.clone();
    d.anchor.pr = Some(pr.number);
    if let Some(sha) = sha {
        d.evidence.push(Evidence {
            source: EvidenceSource::PullRequest,
            revision: Some(sha.clone()),
            at_ms: now,
            text: format!("#{} merged as {}.", pr.number, short(&sha)),
            url: link(&pr.url),
            claim: None,
        });
        d.anchor.merge_sha = Some(sha);
        moved(&mut d, STEP_MAIN_CI, now);
        d.state = DutyState::Open;
        d.next_actor = Actor::Doppel;
        return Step::To(Box::new(d));
    }
    if duty.step == STEP_MERGED {
        return Step::Blind(format!(
            "GitHub did not say which commit merged #{}",
            pr.number
        ));
    }
    d.evidence.push(Evidence {
        source: EvidenceSource::PullRequest,
        at_ms: now,
        text: format!(
            "#{} merged; which commit merged it is not known yet.",
            pr.number
        ),
        url: link(&pr.url),
        ..Evidence::default()
    });
    moved(&mut d, STEP_MERGED, now);
    d.state = DutyState::Open;
    d.next_actor = Actor::Doppel;
    Step::To(Box::new(d))
}

/// A workflow run's result at the merge commit.
enum Verdict<'a> {
    Passed(&'a CiRun),
    Failed(&'a CiRun),
}

fn main_ci_step(duty: &Duty, seen: &Seen) -> Step {
    let now = seen.now_ms;
    let (Some(n), Some(sha)) = (duty.anchor.pr, duty.anchor.merge_sha.as_deref()) else {
        return Step::Stay;
    };
    let Some(branch) = seen.default_branch.as_deref() else {
        return Step::Blind("the default branch is not known".to_string());
    };
    let runs = match seen.ci.get(branch) {
        None | Some(Look::NotAsked) => return Step::Stay,
        Some(Look::Blind(why)) => return Step::Blind(why.clone()),
        Some(Look::Gone) => return Step::Blind(format!("no runs listed for {branch}")),
        Some(Look::Seen(runs)) => runs,
    };
    let workflows = push_workflows(runs);
    let mut d = duty.clone();
    let mut detail = FixDetail::of(duty);
    detail.branch = branch.to_string();
    if workflows.is_empty() {
        detail.no_ci = true;
        detail.write(&mut d);
        to_deploy(
            &mut d,
            now,
            format!("{branch} has no CI."),
            EvidenceSource::Ci,
            None,
        );
        return Step::To(Box::new(d));
    }
    let mut verdicts: Vec<Verdict<'_>> = Vec::new();
    for workflow in &workflows {
        // Newest first: the newest finished run at the merge commit or one
        // that includes it decides; a cancelled or skipped run is no result.
        for run in runs
            .iter()
            .filter(|r| &r.workflow == workflow && includes(seen, sha, &r.head_sha))
            .filter(|r| r.status == "completed")
        {
            match run.conclusion.as_str() {
                "success" => {
                    verdicts.push(Verdict::Passed(run));
                    break;
                }
                "failure" | "timed_out" | "startup_failure" => {
                    verdicts.push(Verdict::Failed(run));
                    break;
                }
                _ => {}
            }
        }
    }
    let failed: Vec<&CiRun> = verdicts
        .iter()
        .filter_map(|v| match v {
            Verdict::Failed(run) => Some(*run),
            Verdict::Passed(_) => None,
        })
        .collect();
    if let Some(first) = failed.first() {
        let names: Vec<&str> = failed.iter().map(|r| r.workflow.as_str()).collect();
        return block(
            duty,
            &d,
            now,
            format!(
                "#{n} merged, but CI on {branch} failed: {}.",
                names.join(", ")
            ),
            EvidenceSource::Ci,
            link(&first.url),
        );
    }
    let passed: Vec<&CiRun> = verdicts
        .iter()
        .filter_map(|v| match v {
            Verdict::Passed(run) => Some(*run),
            Verdict::Failed(_) => None,
        })
        .collect();
    if passed.len() == workflows.len() {
        detail.write(&mut d);
        let names: Vec<&str> = passed.iter().map(|r| r.workflow.as_str()).collect();
        to_deploy(
            &mut d,
            now,
            format!(
                "CI on {branch} passed at {}: {}.",
                short(sha),
                names.join(", ")
            ),
            EvidenceSource::Ci,
            passed.first().and_then(|r| link(&r.url)),
        );
        return Step::To(Box::new(d));
    }
    if now.saturating_sub(duty.step_since_ms) >= GIVE_UP_MS {
        let missing: Vec<&str> = workflows
            .iter()
            .filter(|w| !passed.iter().any(|r| &&r.workflow == w))
            .map(String::as_str)
            .collect();
        return block(
            duty,
            &d,
            now,
            format!(
                "#{n} merged, but CI on {branch} was not seen for {}.",
                missing.join(", ")
            ),
            EvidenceSource::Ci,
            None,
        );
    }
    Step::Stay
}

/// The workflows that run on pushes to the branch: the distinct names among
/// its listed runs with event `push`, newest first.
fn push_workflows(runs: &[CiRun]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for run in runs.iter().filter(|r| r.event == "push") {
        if !run.workflow.is_empty() && !names.contains(&run.workflow) {
            names.push(run.workflow.clone());
        }
    }
    names
}

fn deploy_step(duty: &Duty, seen: &Seen) -> Step {
    let now = seen.now_ms;
    let (Some(n), Some(sha)) = (duty.anchor.pr, duty.anchor.merge_sha.as_deref()) else {
        return Step::Stay;
    };
    let Some(branch) = seen.default_branch.as_deref() else {
        return Step::Blind("the default branch is not known".to_string());
    };
    let deployed = match &seen.deployments {
        Look::NotAsked => return Step::Stay,
        Look::Blind(why) => return Step::Blind(why.clone()),
        Look::Gone => return Step::Blind("the deployments could not be listed".to_string()),
        Look::Seen(deployed) => deployed,
    };
    let mut d = duty.clone();
    let mut detail = FixDetail::of(duty);
    if !detail.owed_known {
        let owed = owed_environments(duty, deployed, branch);
        detail.owed_known = true;
        if detail.branch.is_empty() {
            detail.branch = branch.to_string();
        }
        detail.write(&mut d);
        if owed.is_empty() {
            to_symptom(
                &mut d,
                now,
                format!("Nothing deploys from {branch}."),
                EvidenceSource::Deployment,
                None,
            );
            return Step::To(Box::new(d));
        }
        d.anchor.environments = owed;
    }
    let mut reached: Vec<&Deployed> = Vec::new();
    let mut missing: Vec<&str> = Vec::new();
    for environment in &d.anchor.environments {
        // Only that environment's newest deployment counts, and only when
        // it is the merge commit or one that includes it.
        let newest = deployed
            .iter()
            .find(|x| &x.environment == environment)
            .filter(|x| includes(seen, sha, &x.sha));
        match newest {
            Some(x) if x.state == "success" => reached.push(x),
            Some(x) if matches!(x.state.as_str(), "failure" | "error") => {
                return block(
                    duty,
                    &d,
                    now,
                    format!("#{n} merged, but the deployment to {environment} failed."),
                    EvidenceSource::Deployment,
                    link(&x.url),
                );
            }
            _ => missing.push(environment),
        }
    }
    if missing.is_empty() {
        let names: Vec<&str> = reached.iter().map(|x| x.environment.as_str()).collect();
        d.anchor.deployed_at_ms = Some(now);
        let url = reached.first().and_then(|x| link(&x.url));
        to_symptom(
            &mut d,
            now,
            format!("Deployed to {}.", names.join(" and ")),
            EvidenceSource::Deployment,
            url,
        );
        return Step::To(Box::new(d));
    }
    if now.saturating_sub(duty.step_since_ms) >= DEPLOY_WAIT_MS {
        return block(
            duty,
            &d,
            now,
            format!(
                "#{n} merged, but no deployment of it to {} was seen.",
                missing.join(" or ")
            ),
            EvidenceSource::Deployment,
            None,
        );
    }
    d.state = DutyState::Waiting;
    d.next_actor = Actor::Outside;
    d.result = None;
    changed(duty, d)
}

/// The environments a deployment of the fix is owed to: each
/// `deployments:<environment>` report the fix was about, and each
/// environment whose newest deployment came from the default branch.
fn owed_environments(duty: &Duty, deployed: &[Deployed], branch: &str) -> Vec<String> {
    let mut owed: Vec<String> = duty
        .anchor
        .keys
        .iter()
        .filter_map(|k| {
            k.strip_prefix(WATCH_DEPLOYMENTS)
                .and_then(|rest| rest.strip_prefix(':'))
        })
        .filter(|e| !e.is_empty())
        .map(str::to_string)
        .collect();
    for x in deployed {
        let from = x
            .ref_name
            .strip_prefix("refs/heads/")
            .unwrap_or(&x.ref_name);
        if from == branch && !x.environment.is_empty() && !owed.contains(&x.environment) {
            owed.push(x.environment.clone());
        }
    }
    owed
}

fn symptom_step(duty: &Duty, ledger: &Ledger, seen: &Seen) -> Step {
    let now = seen.now_ms;
    let Some(n) = duty.anchor.pr else {
        return Step::Stay;
    };
    let mut d = duty.clone();
    for key in &duty.anchor.keys {
        if d.anchor.confirmed.contains(key) {
            continue;
        }
        // Only an answer from a beat after this step began: after the
        // deployment, not the one that led here.
        let Some(outcome) = seen
            .outcomes
            .get(key)
            .filter(|o| o.at_ms > duty.step_since_ms)
        else {
            continue;
        };
        if outcome.failing {
            return block(
                duty,
                &d,
                now,
                format!(
                    "#{n} merged, but “{}” is still reported.",
                    summary(ledger, key)
                ),
                EvidenceSource::Watch,
                None,
            );
        }
        d.anchor.confirmed.push(key.clone());
    }
    let open: Vec<&String> = d
        .anchor
        .keys
        .iter()
        .filter(|k| !d.anchor.confirmed.contains(k))
        .collect();
    if open.is_empty() {
        let result = if d.anchor.keys.is_empty() {
            format!("#{n} merged{}.", done_parts(&d))
        } else {
            format!("Fixed: #{n} merged{}; the report is gone.", done_parts(&d))
        };
        d.state = DutyState::Done;
        d.next_actor = Actor::Doppel;
        d.retry_at_ms = None;
        d.evidence.push(Evidence {
            source: if d.anchor.keys.is_empty() {
                EvidenceSource::Code
            } else {
                EvidenceSource::Watch
            },
            revision: d.anchor.merge_sha.clone(),
            at_ms: now,
            text: result.clone(),
            ..Evidence::default()
        });
        d.result = Some(result);
        return Step::To(Box::new(d));
    }
    if now.saturating_sub(duty.step_since_ms) >= GIVE_UP_MS {
        let first = open[0].clone();
        return block(
            duty,
            &d,
            now,
            format!(
                "doppel could not check whether “{}” is gone.",
                summary(ledger, &first)
            ),
            EvidenceSource::Watch,
            None,
        );
    }
    changed(duty, d)
}

/// `, CI passed` (or `, {branch} has no CI`), then `, deployed to {env}`.
fn done_parts(d: &Duty) -> String {
    let detail = FixDetail::of(d);
    let mut parts = String::new();
    if !detail.no_ci {
        parts.push_str(", CI passed");
    } else if !detail.branch.is_empty() {
        let _ = write!(parts, ", {} has no CI", detail.branch);
    }
    if d.anchor.deployed_at_ms.is_some() && !d.anchor.environments.is_empty() {
        let _ = write!(
            parts,
            ", deployed to {}",
            d.anchor.environments.join(" and ")
        );
    }
    parts
}

// ---- helpers ----------------------------------------------------------------

fn item_of<'a>(duty: &Duty, ledger: &'a Ledger) -> Option<&'a DoppelItem> {
    let id = duty.item_id.as_deref()?;
    ledger.items.iter().find(|i| i.id == id)
}

/// The dispatch this duty follows, from its subject (`fix:<id>@<ms>`).
fn dispatched_at(duty: &Duty) -> Option<u64> {
    duty.subject.rsplit_once('@')?.1.parse().ok()
}

fn merge_sha(pr: &FixPr) -> Option<&str> {
    pr.merge_sha.as_deref().filter(|s| !s.trim().is_empty())
}

fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn link(url: &str) -> Option<String> {
    (!url.trim().is_empty()).then(|| url.to_string())
}

/// One line, redacted and clipped, for a title or a quoted summary.
fn line(text: &str) -> String {
    let text = redact_text(&text.split_whitespace().collect::<Vec<_>>().join(" "));
    if text.chars().count() <= MAX_LINE {
        return text;
    }
    let mut clipped: String = text.chars().take(MAX_LINE - 1).collect();
    clipped.push('…');
    clipped
}

/// What a report says, as the ledger last had it; else its key.
fn summary(ledger: &Ledger, key: &str) -> String {
    ledger
        .facts
        .get(key)
        .map(|f| f.summary.as_str())
        .filter(|s| !s.trim().is_empty())
        .map_or_else(|| line(key), line)
}

/// On to `step`, now: the step's clock restarts, nothing is tried yet, and
/// an earlier blocker's result no longer holds.
fn moved(d: &mut Duty, step: &str, now: u64) {
    d.step = step.to_string();
    d.step_since_ms = now;
    d.attempts = 0;
    d.result = None;
}

fn to_deploy(d: &mut Duty, now: u64, text: String, source: EvidenceSource, url: Option<String>) {
    d.evidence.push(Evidence {
        source,
        revision: d.anchor.merge_sha.clone(),
        at_ms: now,
        text,
        url,
        claim: None,
    });
    moved(d, STEP_DEPLOY, now);
    d.state = DutyState::Open;
    d.next_actor = Actor::Doppel;
}

fn to_symptom(d: &mut Duty, now: u64, text: String, source: EvidenceSource, url: Option<String>) {
    d.evidence.push(Evidence {
        source,
        revision: d.anchor.merge_sha.clone(),
        at_ms: now,
        text,
        url,
        claim: None,
    });
    moved(d, STEP_SYMPTOM, now);
    d.anchor.confirmed.clear();
    d.state = DutyState::Open;
    d.next_actor = Actor::Doppel;
}

/// The duty dropped with `result`: no longer owed.
fn dropped(duty: &Duty, now: u64, result: &str, url: Option<String>) -> Duty {
    let mut d = duty.clone();
    d.state = DutyState::Dropped;
    d.next_actor = Actor::Doppel;
    d.retry_at_ms = None;
    d.evidence.push(Evidence {
        source: if url.is_some() {
            EvidenceSource::PullRequest
        } else {
            EvidenceSource::Code
        },
        revision: d.anchor.merge_sha.clone(),
        at_ms: now,
        text: result.to_string(),
        url,
        claim: None,
    });
    d.result = Some(result.to_string());
    d
}

/// `d` (the duty as this step left it) handed to the developer with
/// `result`. Already blocked on them for the same reason: nothing changes.
fn block(
    before: &Duty,
    d: &Duty,
    now: u64,
    result: String,
    source: EvidenceSource,
    url: Option<String>,
) -> Step {
    let same = before.state == DutyState::Blocked
        && before.next_actor == Actor::Developer
        && before.result.as_deref() == Some(result.as_str())
        && before.anchor == d.anchor
        && before.detail == d.detail
        && before.step == d.step;
    if same {
        return Step::Stay;
    }
    let mut b = d.clone();
    b.state = DutyState::Blocked;
    b.next_actor = Actor::Developer;
    b.evidence.push(Evidence {
        source,
        revision: b.anchor.merge_sha.clone(),
        at_ms: now,
        text: result.clone(),
        url,
        claim: None,
    });
    b.result = Some(result);
    Step::To(Box::new(b))
}

fn changed(before: &Duty, after: Duty) -> Step {
    if after == *before {
        Step::Stay
    } else {
        Step::To(Box::new(after))
    }
}
