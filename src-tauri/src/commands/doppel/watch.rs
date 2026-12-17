//! doppel's watches: cheap, model-free collectors that turn connected
//! services into [`Fact`]s on every heartbeat.
//!
//! Together with the session journal and the ideas look they cover the
//! lifecycle from review to the running system:
//!
//! | Stage   | Watch             | Source                                          |
//! |---------|-------------------|-------------------------------------------------|
//! | review  | `pull_requests`   | `gh pr list` — review requested / changes asked |
//! | ship    | `ci`              | `gh run list` on the default branch and the     |
//! |         |                   | newest release's tag                            |
//! | ship    | `dependabot_prs`  | `gh pr list --author app/dependabot`            |
//! | ship    | `security_alerts` | `gh api repos/{owner}/{repo}/dependabot/alerts` |
//! | ship    | `audit`           | `cargo audit` / `npm audit`, when installed     |
//! | operate | `deployments`     | `gh api repos/{owner}/{repo}/deployments`       |
//! | operate | `issues`          | `gh issue list`                                 |
//!
//! Each is a registered source ([`POLLED`]): its id, label, stage and
//! whether it is outside-written live in `raum_core::doppel::sources`, its
//! poll function here. Next to them run the **custom watches** a user
//! declared ([`collect_custom`]): one read-only command each, checked by
//! `validate_probe`, run as an argv with a timeout and an output cap.
//!
//! Everything goes through CLIs the user already installed and
//! authenticated; raum opens no connection of its own. A watch that cannot
//! run (no `gh`, alerts disabled, tool missing) is simply left out of
//! [`WatchReport::collected`], so its earlier facts are not mistaken for
//! "cleared".
//!
//! Parsing is split from collection so it can be tested on recorded JSON.

use std::fmt::Write as _;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use raum_core::config::{DependabotMerge, DoppelConfig};
pub use raum_core::doppel::duty::maintain::Checks;
use raum_core::doppel::duty::maintain::{
    self, AlertRow, Bump, FailingCheck, UpdatePr, bump_of, parse_alerts,
};
use raum_core::doppel::duty::respond::{self, IssueRow};
use raum_core::doppel::duty::str_at;
use raum_core::doppel::headless::SCRUBBED_ENV;
use raum_core::doppel::knowledge::redact_output;
use raum_core::doppel::routines::parse_utc_offset;
use raum_core::doppel::sources::{
    Feed, SourceState, SourceStatus, WATCH_OUTPUT_CHARS, WatchOutcome, builtin_source, watch_status,
};
use raum_core::doppel::workflow::{CiObservation, RunRef, SHARED_NAME, Seen, WorkflowRef};
use raum_core::doppel::{
    Fact, FixPr, WATCH_AUDIT, WATCH_CI, WATCH_DEPENDABOT_PRS, WATCH_DEPLOYMENTS, WATCH_ISSUES,
    WATCH_PULL_REQUESTS, WATCH_SECURITY_ALERTS, redact_text,
};
use serde_json::Value;
use tracing::debug;

use crate::commands::github::gh;

#[cfg(test)]
mod answer_tests;
#[cfg(test)]
mod workflow_tests;

const AUDIT_TIMEOUT: Duration = Duration::from_secs(90);
/// Ceiling on one run of a probe or a custom watch.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
/// Individual facts per watch; the rest is folded into one summary line.
const MAX_FACTS_PER_WATCH: usize = 8;
/// Open issues asked for per beat: the aggregate fact's page, and what
/// respond's sync follows from (plan 60 §3.1).
const ISSUES_LISTED: usize = 50;
/// Open Dependabot alerts asked for per beat (GitHub's largest page).
const ALERTS_LISTED: usize = 100;
/// Runs on the default branch asked for per beat. A workflow whose newest
/// finished run falls outside them is not seen, and its failure would read
/// as cleared — so the window is GitHub's largest page, not a few pushes.
const CI_RUNS_LISTED: &str = "100";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependabotPr {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub head_sha: String,
    pub mergeable: bool,
    pub draft: bool,
    pub checks: Checks,
    /// What maintain also reads (plan 60 §3.2).
    pub head_ref: String,
    pub created_ms: u64,
    pub conflicting: bool,
    pub failing: Vec<FailingCheck>,
    /// Every commit on it was written by Dependabot: nobody else touched
    /// it. False when its commits could not be read.
    pub bot_only: bool,
}

impl DependabotPr {
    /// The pull request as maintain sees it.
    pub fn update(&self) -> UpdatePr {
        UpdatePr {
            number: self.number,
            title: self.title.clone(),
            url: self.url.clone(),
            head_sha: self.head_sha.clone(),
            head_ref: self.head_ref.clone(),
            created_ms: self.created_ms,
            mergeable: self.mergeable,
            conflicting: self.conflicting,
            draft: self.draft,
            checks: self.checks,
            failing: self.failing.clone(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct WatchReport {
    /// Watches that actually ran this beat.
    pub collected: Vec<String>,
    /// Watches that were meant to run and could not, with the reason in
    /// words for the user. "Nothing to report" must never be said about
    /// something doppel could not see.
    pub blind: Vec<(String, String)>,
    /// Standing facts: reconciled against the ledger, cleared when gone.
    pub facts: Vec<Fact>,
    /// One-off reports (a `change` watch's result changed): journalled as
    /// they are, never reconciled.
    pub events: Vec<Fact>,
    /// Watches that ran but could judge only some fact keys (CI sees the
    /// workflows with a finished run in its window): a fact of the watch is
    /// cleared only when its key is listed and it was not reported.
    pub judged: Vec<(String, Vec<String>)>,
    /// Watches that ran but dropped some of what they found past their
    /// cap: listed in `judged` with exactly the keys they returned, so
    /// nothing they left out reads as gone.
    pub capped: Vec<String>,
    pub dependabot: Vec<DependabotPr>,
    /// Dependabot pull requests doppel asked something of (a rebase, a
    /// re-run) after `dependabot` was read: what is listed for them is
    /// from before the ask, so maintain's sync leaves them for next beat.
    pub asked: Vec<u64>,
    /// The open Dependabot alerts read, every severity: what maintain's
    /// sync reads (`duties::maintain`).
    pub alerts: Vec<AlertRow>,
    /// The open issues, one row each, when the issues watch ran: what
    /// respond's sync reads (`duties::respond`).
    pub issues: Vec<IssueRow>,
    /// What the CI watch read about each workflow's newest finished run on
    /// the default branch, by repository, workflow and run id, when it ran
    /// and GitHub said: what learned responsibilities bind an incident to
    /// (`workflow::observe`). Ids and names only, never a log.
    pub ci: Option<CiObservation>,
}

impl WatchReport {
    pub fn redact(&mut self) {
        for fact in self.facts.iter_mut().chain(&mut self.events) {
            fact.redact();
        }
        for (_, reason) in &mut self.blind {
            *reason = redact_text(reason);
        }
    }

    fn record_poll(&mut self, id: &str, polled: Polled) {
        if let Some(why) = polled.incomplete {
            self.blind.push((id.to_string(), why));
        } else if polled.capped {
            // Only what it returned is judged: what it dropped is unknown.
            let keys = polled.facts.iter().map(|f| f.key.clone()).collect();
            self.judged.push((id.to_string(), keys));
            self.capped.push(id.to_string());
        } else if let Some(keys) = polled.judged {
            self.judged.push((id.to_string(), keys));
        } else {
            self.collected.push(id.to_string());
        }
        self.facts.extend(polled.facts);
        self.dependabot.extend(polled.dependabot);
        self.alerts.extend(polled.alerts);
        self.issues.extend(polled.issues);
        if polled.ci.is_some() {
            self.ci = polled.ci;
        }
    }
}

/// What one built-in source's poll produced.
#[derive(Debug, Default)]
struct Polled {
    facts: Vec<Fact>,
    dependabot: Vec<DependabotPr>,
    alerts: Vec<AlertRow>,
    issues: Vec<IssueRow>,
    /// Keep facts already reported, but don't clear absent ones.
    incomplete: Option<String>,
    /// The poll ran, but saw only part of what the watch covers: these are
    /// the fact keys it could judge. A fact of this watch not among them
    /// keeps its last state — absent is unknown, not cleared.
    judged: Option<Vec<String>>,
    /// It found more than it reports (past [`MAX_FACTS_PER_WATCH`]): only
    /// the keys it returned are judged.
    capped: bool,
    /// The CI watch's identities of what it read ([`WatchReport::ci`]).
    ci: Option<CiObservation>,
}

impl Polled {
    fn facts(facts: impl IntoIterator<Item = Fact>) -> Self {
        Self {
            facts: facts.into_iter().collect(),
            ..Self::default()
        }
    }
}

/// `Ok(Some)`: it ran. `Ok(None)`: nothing to run here (no audit tool or
/// lockfile). `Err`: it could not be read, and why, for the user.
type PollFuture<'a> = Pin<Box<dyn Future<Output = Result<Option<Polled>, String>> + Send + 'a>>;

/// A built-in source doppel polls on the heartbeat.
pub struct PolledSource {
    pub id: &'static str,
    poll: for<'a> fn(&'a Path) -> PollFuture<'a>,
}

/// The polled built-in sources, in the order they run. Their metadata
/// (label, stage, outside-written) is `sources::builtin_source(id)`.
pub const POLLED: &[PolledSource] = &[
    PolledSource {
        id: WATCH_DEPENDABOT_PRS,
        poll: |root| Box::pin(poll_dependabot_prs(root)),
    },
    PolledSource {
        id: WATCH_SECURITY_ALERTS,
        poll: |root| Box::pin(poll_security_alerts(root)),
    },
    PolledSource {
        id: WATCH_CI,
        poll: |root| Box::pin(poll_ci(root)),
    },
    PolledSource {
        id: WATCH_PULL_REQUESTS,
        poll: |root| Box::pin(poll_pull_requests(root)),
    },
    PolledSource {
        id: WATCH_DEPLOYMENTS,
        poll: |root| Box::pin(poll_deployments(root)),
    },
    PolledSource {
        id: WATCH_ISSUES,
        poll: |root| Box::pin(poll_issues(root)),
    },
    PolledSource {
        id: WATCH_AUDIT,
        poll: |root| Box::pin(poll_audit(root)),
    },
];

fn needs_github(id: &str) -> bool {
    builtin_source(id).is_some_and(|s| s.feed == Feed::Github)
}

/// Pull requests on the branches doppel's fixes were started on, open or
/// not, as `(branch, pull request)`. `branches` are the ones the ledger
/// recorded, whatever their prefix (`ada/doppel/…`); a branch under
/// `doppel/` still counts, for fixes started before branches were recorded.
/// `None` when GitHub could not be asked.
///
/// Each recorded branch is asked about on its own (`gh pr list --head`,
/// one `gh` process at a time, inside the shared limit), so a fix's pull
/// request is found however many others were opened since. Only `legacy`
/// fixes — started before branches were recorded — fall back to scanning
/// the newest pull requests for a `doppel/…` branch.
pub async fn fix_prs(
    root: &Path,
    branches: &[String],
    legacy: bool,
) -> Option<Vec<(String, FixPr)>> {
    let mut prs = Vec::new();
    let mut answered = false;
    for branch in branches {
        let out = gh::run(
            root,
            &[
                "pr",
                "list",
                "--head",
                branch,
                "--state",
                "all",
                "--limit",
                "1",
                "--json",
                FIX_PR_FIELDS,
            ],
        )
        .await;
        if let Some(json) = ok_json(out) {
            answered = true;
            prs.extend(newest_fix_pr(&json, branch));
        }
    }
    if legacy {
        let out = gh::run(
            root,
            &[
                "pr",
                "list",
                "--state",
                "all",
                "--limit",
                "60",
                "--json",
                FIX_PR_FIELDS,
            ],
        )
        .await;
        if let Some(json) = ok_json(out) {
            answered = true;
            prs.extend(
                parse_fix_prs(&json, &[])
                    .into_iter()
                    .filter(|(branch, _)| !branches.contains(branch)),
            );
        }
    }
    answered.then_some(prs)
}

const FIX_PR_FIELDS: &str = "number,url,state,title,additions,deletions,files,headRefName,headRefOid,mergeCommit,statusCheckRollup";

/// The newest pull request on exactly `branch` in a `gh pr list --head`
/// answer (newest first). Older ones on the same branch — an earlier
/// attempt — must not overwrite what the newest says.
fn newest_fix_pr(json: &Value, branch: &str) -> Option<(String, FixPr)> {
    parse_fix_prs(json, &[branch.to_string()])
        .into_iter()
        .find(|(b, _)| b == branch)
}

pub fn parse_fix_prs(json: &Value, branches: &[String]) -> Vec<(String, FixPr)> {
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(|pr| {
            let branch = str_at(pr, &["headRefName"]);
            let recorded = branches.iter().any(|b| b == branch);
            if !recorded && !branch.starts_with("doppel/") {
                return None;
            }
            Some((
                branch.to_string(),
                FixPr {
                    number: pr.get("number")?.as_u64()?,
                    url: str_at(pr, &["url"]).to_string(),
                    state: str_at(pr, &["state"]).to_ascii_lowercase(),
                    checks: match rollup(pr.get("statusCheckRollup")) {
                        Checks::Green => "green",
                        Checks::Red => "red",
                        Checks::Pending => "pending",
                        Checks::None => "none",
                    }
                    .to_string(),
                    merge_sha: Some(str_at(pr, &["mergeCommit", "oid"]))
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    head_sha: Some(str_at(pr, &["headRefOid"]))
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    title: Some(str_at(pr, &["title"]))
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    additions: pr.get("additions").and_then(Value::as_u64),
                    deletions: pr.get("deletions").and_then(Value::as_u64),
                    files: pr
                        .get("files")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(|f| str_at(f, &["path"]).to_string())
                        .filter(|p| !p.is_empty())
                        .collect(),
                },
            ))
        })
        .collect()
}

/// Run every built-in watch that is not muted. Never fails; a watch that
/// cannot run contributes nothing.
pub async fn collect(root: &Path, muted: impl Fn(&str) -> bool) -> WatchReport {
    let mut report = WatchReport::default();
    let gh_status = gh::status().await;
    let github = gh_status.installed && !gh_status.hosts.is_empty();

    for source in POLLED {
        if muted(source.id) || (needs_github(source.id) && !github) {
            continue;
        }
        match (source.poll)(root).await {
            Ok(Some(polled)) => report.record_poll(source.id, polled),
            Ok(None) => {}
            Err(why) => report.blind.push((source.id.to_string(), why)),
        }
    }

    if !github {
        let why = if gh_status.installed {
            "gh is not signed in"
        } else {
            "the gh CLI is not installed"
        };
        for source in POLLED.iter().filter(|s| needs_github(s.id)) {
            if !muted(source.id) {
                report.blind.push((source.id.to_string(), why.to_string()));
            }
        }
    }

    debug!(
        root = %root.display(),
        collected = ?report.collected,
        blind = ?report.blind,
        facts = report.facts.len(),
        "doppel: watches collected"
    );
    report
}

async fn poll_dependabot_prs(root: &Path) -> Result<Option<Polled>, String> {
    let out = gh::run(
        root,
        &[
            "pr",
            "list",
            "--author",
            "app/dependabot",
            "--state",
            "open",
            "--limit",
            "30",
            "--json",
            "number,title,url,headRefOid,headRefName,createdAt,mergeable,isDraft,\
             statusCheckRollup,commits",
        ],
    )
    .await;
    let prs = parse_dependabot_prs(&gh_json(out)?);
    Ok(Some(Polled {
        facts: dependabot_fact(&prs).into_iter().collect(),
        dependabot: prs,
        ..Polled::default()
    }))
}

async fn poll_security_alerts(root: &Path) -> Result<Option<Polled>, String> {
    let path =
        format!("repos/{{owner}}/{{repo}}/dependabot/alerts?state=open&per_page={ALERTS_LISTED}");
    let out = gh::run(root, &["api", &path]).await;
    // 403/404 (alerts disabled, no permission) → watch did not run, and
    // GitHub's own words say why ("Dependabot alerts are disabled for this
    // repository").
    Ok(Some(security_alerts_polled(&gh_json(out)?)))
}

/// One page of open alerts. A full page is not all of them: what it shows
/// is reported, but nothing missing from it counts as fixed — a critical
/// alert pushed to the second page by newer ones is not "cleared".
fn security_alerts_polled(json: &Value) -> Polled {
    let mut polled = Polled::facts(parse_security_alerts(json));
    polled.alerts = parse_alerts(json);
    polled.capped = severe_alerts(json) > MAX_FACTS_PER_WATCH;
    if json.as_array().is_some_and(|a| a.len() >= ALERTS_LISTED) {
        polled.incomplete = Some(format!(
            "{ALERTS_LISTED} or more open alerts; only the newest {ALERTS_LISTED} were read"
        ));
    }
    polled
}

async fn poll_ci(root: &Path) -> Result<Option<Polled>, String> {
    let repo = gh::run(
        root,
        &[
            "repo",
            "view",
            "--json",
            "defaultBranchRef,id,nameWithOwner",
        ],
    )
    .await;
    let repo = gh_json(repo)?;
    let branch = str_at(&repo, &["defaultBranchRef", "name"])
        .trim()
        .to_string();
    if branch.is_empty() {
        return Err("the repository has no default branch on GitHub".to_string());
    }
    let list = |fields: &'static str| {
        let branch = branch.clone();
        async move {
            gh::run(
                root,
                &[
                    "run",
                    "list",
                    "--branch",
                    &branch,
                    "--limit",
                    CI_RUNS_LISTED,
                    "--json",
                    fields,
                ],
            )
            .await
        }
    };
    // With the ids learned responsibilities bind to; a `gh` too old to
    // know one of them still gets the plain list, without identities.
    let (runs, ci) = match gh_json(list(CI_RUN_FIELDS).await) {
        Ok(runs) => {
            let observed = parse_ci_observation(&repo, &runs, &branch);
            (runs, Some(observed))
        }
        Err(e) if e.to_ascii_lowercase().contains("unknown json field") => {
            (gh_json(list(CI_RUN_FIELDS_PLAIN).await)?, None)
        }
        Err(e) => return Err(e),
    };
    let mut facts = parse_ci_runs(&runs, &branch);
    // A workflow with no finished run in the window (a nightly one in a
    // busy repository) is unknown: its last failure stands.
    let mut judged = ci_judged(&runs, &facts, branch_key);
    // The newest release's tag too, under keys of its own. Unread, what it
    // reported before stands.
    if let Some(tag) = newest_release_tag(root).await {
        let out = gh::run(
            root,
            &[
                "run",
                "list",
                "--branch",
                &tag,
                "--limit",
                "20",
                "--json",
                CI_RUN_FIELDS_PLAIN,
            ],
        )
        .await;
        if let Ok(tag_runs) = gh_json(out) {
            let mut tag_facts = parse_release_runs(&tag_runs, &tag);
            tag_facts.truncate(MAX_FACTS_PER_WATCH.saturating_sub(facts.len()));
            judged.extend(ci_judged(&tag_runs, &tag_facts, release_key));
            facts.extend(tag_facts);
        }
    }
    Ok(Some(Polled {
        judged: Some(judged),
        facts,
        ci,
        ..Polled::default()
    }))
}

/// What `gh run list` is asked for on the default branch: what the facts
/// read, and the ids of the repository's workflow and run (`databaseId`
/// stays the same across a rerun), the branch it ran on and what started
/// it.
const CI_RUN_FIELDS: &str =
    "workflowName,status,conclusion,url,headSha,databaseId,workflowDatabaseId,headBranch,event";
/// What the facts alone read.
const CI_RUN_FIELDS_PLAIN: &str = "workflowName,status,conclusion,url,headSha";

/// Why a workflow's run cannot be told apart, for the owner.
const NO_IDS: &str = "GitHub did not say which workflow or run this is";
const NO_REPO: &str = "GitHub did not say which repository this is";
const OTHER_BRANCH: &str = "its newest run was not a push to the default branch";

/// Per default-branch workflow key, what its newest finished run is, by
/// id: the same run `parse_ci_runs` reads. Two workflows sharing one name
/// (two files, or one renamed onto another's name) are ambiguous, and so is
/// a run of a pull request whose branch has the default branch's name, or
/// one GitHub gave no ids for. A workflow with no finished run in the
/// window is absent: unknown, not passing.
pub fn parse_ci_observation(repo: &Value, runs: &Value, branch: &str) -> CiObservation {
    let repo_id = str_at(repo, &["id"]).trim().to_string();
    let name = str_at(repo, &["nameWithOwner"]).trim().to_string();
    let rows: Vec<&Value> = runs.as_array().into_iter().flatten().collect();
    let mut workflows = std::collections::BTreeMap::new();
    for run in &rows {
        let workflow = str_at(run, &["workflowName"]);
        let key = branch_key(workflow);
        if workflow.is_empty()
            || workflows.contains_key(&key)
            || str_at(run, &["status"]) != "completed"
        {
            continue;
        }
        let ambiguous = |why: &str| Seen::Ambiguous {
            why: why.to_string(),
        };
        let ids: std::collections::BTreeSet<u64> = rows
            .iter()
            .filter(|r| str_at(r, &["workflowName"]) == workflow)
            .filter_map(|r| r.get("workflowDatabaseId").and_then(Value::as_u64))
            .filter(|id| *id != 0)
            .collect();
        let workflow_id = run
            .get("workflowDatabaseId")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let run_id = run.get("databaseId").and_then(Value::as_u64).unwrap_or(0);
        let head_branch = str_at(run, &["headBranch"]);
        let event = str_at(run, &["event"]);
        let seen = if repo_id.is_empty() {
            ambiguous(NO_REPO)
        } else if ids.len() > 1 {
            ambiguous(SHARED_NAME)
        } else if workflow_id == 0 || run_id == 0 {
            ambiguous(NO_IDS)
        } else if (!head_branch.is_empty() && head_branch != branch)
            || event.starts_with("pull_request")
        {
            ambiguous(OTHER_BRANCH)
        } else {
            Seen::Run {
                workflow: WorkflowRef {
                    repo_id: repo_id.clone(),
                    repo: name.clone(),
                    workflow_id,
                    workflow: workflow.to_string(),
                    branch: branch.to_string(),
                },
                run: RunRef {
                    run_id,
                    head_sha: str_at(run, &["headSha"]).to_string(),
                    url: str_at(run, &["url"]).to_string(),
                    event: event.to_string(),
                },
                failing: matches!(
                    str_at(run, &["conclusion"]),
                    "failure" | "timed_out" | "startup_failure"
                ),
            }
        };
        workflows.insert(key, seen);
    }
    CiObservation {
        repo_id,
        repo: name,
        default_branch: branch.to_string(),
        workflows,
    }
}

/// The newest published release's tag (not a draft or a prerelease).
async fn newest_release_tag(root: &Path) -> Option<String> {
    let out = gh::run(
        root,
        &["release", "view", "--json", "tagName", "-q", ".tagName"],
    )
    .await;
    let tag = gh_ok(out).ok()?.stdout.trim().to_string();
    (!tag.is_empty()).then_some(tag)
}

/// A workflow's fact key on the default branch.
fn branch_key(workflow: &str) -> String {
    format!("{WATCH_CI}:{workflow}")
}

/// A workflow's fact key on the newest release's tag, whichever tag that
/// is: a later release whose run passes clears it.
fn release_key(workflow: &str) -> String {
    format!("{WATCH_CI}:{workflow}@release")
}

/// The `key` of every workflow whose state `runs` shows: its newest
/// finished run is there, and it either passed or is among the reported
/// `facts` (a failure past the per-watch cap is not known to be over).
fn ci_judged(runs: &Value, facts: &[Fact], key: fn(&str) -> String) -> Vec<String> {
    let mut seen: Vec<&str> = Vec::new();
    let mut keys = Vec::new();
    for run in runs.as_array().into_iter().flatten() {
        let workflow = str_at(run, &["workflowName"]);
        if workflow.is_empty()
            || seen.contains(&workflow)
            || str_at(run, &["status"]) != "completed"
        {
            continue;
        }
        seen.push(workflow);
        let key = key(workflow);
        let failing = matches!(
            str_at(run, &["conclusion"]),
            "failure" | "timed_out" | "startup_failure"
        );
        if !failing || facts.iter().any(|f| f.key == key) {
            keys.push(key);
        }
    }
    keys
}

async fn poll_pull_requests(root: &Path) -> Result<Option<Polled>, String> {
    let waiting = gh::run(
        root,
        &[
            "pr",
            "list",
            "--state",
            "open",
            "--search",
            "review-requested:@me",
            "--limit",
            "20",
            "--json",
            "number,title,url,author,createdAt",
        ],
    )
    .await;
    let mine = gh::run(
        root,
        &[
            "pr",
            "list",
            "--state",
            "open",
            "--author",
            "@me",
            "--limit",
            "20",
            "--json",
            "number,title,url,reviewDecision,isDraft",
        ],
    )
    .await;
    let (waiting, mine) = (gh_json(waiting)?, gh_json(mine)?);
    Ok(Some(Polled {
        capped: waiting_pull_requests(&waiting, &mine) > MAX_FACTS_PER_WATCH,
        ..Polled::facts(parse_pull_requests(&waiting, &mine))
    }))
}

async fn poll_deployments(root: &Path) -> Result<Option<Polled>, String> {
    let list = gh::run(
        root,
        &["api", "repos/{owner}/{repo}/deployments?per_page=15"],
    )
    .await;
    let list = gh_json(list)?;
    // Newest deployment per environment; one status call each. The watch
    // only counts as having run when every one of them answered —
    // otherwise a rate-limited call would make a known failure look
    // cleared.
    let mut facts = Vec::new();
    let mut read = Vec::new();
    for (environment, id) in newest_per_environment(&list) {
        let path = format!("repos/{{owner}}/{{repo}}/deployments/{id}/statuses?per_page=1");
        let statuses = gh_json(gh::run(root, &["api", &path]).await)?;
        facts.extend(parse_deployment_status(&environment, &statuses));
        read.push(environment);
    }
    Ok(Some(deployments_polled(facts, &read)))
}

/// Each environment whose newest status was read is judged, failing or
/// not; one past the listed deployments stays unknown.
fn deployments_polled(facts: Vec<Fact>, read: &[String]) -> Polled {
    Polled {
        judged: Some(
            read.iter()
                .map(|environment| format!("{WATCH_DEPLOYMENTS}:{environment}"))
                .collect(),
        ),
        ..Polled::facts(facts)
    }
}

async fn poll_issues(root: &Path) -> Result<Option<Polled>, String> {
    let out = gh::run(
        root,
        &[
            "issue",
            "list",
            "--state",
            "open",
            "--limit",
            &ISSUES_LISTED.to_string(),
            "--json",
            "number,title,url,author,labels,createdAt,updatedAt,assignees,milestone",
        ],
    )
    .await;
    let json = gh_json(out)?;
    Ok(Some(Polled {
        issues: respond::parse_list(&json),
        ..Polled::facts(parse_issues(&json))
    }))
}

/// Run each audit with a lockfile. A partial result can raise findings,
/// but the watch needs all applicable reports before it can clear them.
async fn poll_audit(root: &Path) -> Result<Option<Polled>, String> {
    let mut reports = Vec::new();
    let mut capped = false;
    if root.join("Cargo.lock").is_file() {
        let json = if which::which("cargo-audit").is_ok() {
            run_json(root, "cargo", &["audit", "--json"]).await
        } else {
            None
        };
        capped |= json.as_ref().is_some_and(cargo_audit_capped);
        reports.push(("cargo audit", json.as_ref().and_then(parse_cargo_audit)));
    }
    if root.join("package-lock.json").is_file() {
        let json = run_json(root, "npm", &["audit", "--json"]).await;
        reports.push(("npm audit", json.as_ref().and_then(parse_npm_audit)));
    }
    Ok(audit_reports(reports).map(|polled| Polled { capped, ..polled }))
}

fn audit_reports(reports: Vec<(&str, Option<Vec<Fact>>)>) -> Option<Polled> {
    if reports.is_empty() {
        return None;
    }
    let mut polled = Polled::default();
    let mut missing = Vec::new();
    for (scanner, facts) in reports {
        if let Some(facts) = facts {
            polled.facts.extend(facts);
        } else {
            missing.push(scanner);
        }
    }
    if !missing.is_empty() {
        polled.incomplete = Some(format!("No valid report from {}", missing.join(" or ")));
    }
    Some(polled)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The local offset from UTC in seconds, from `date +%z` (no time-zone
/// crate, no `unsafe`). Cached for an hour, so a daylight-saving change is
/// picked up. `0` when it cannot be read. Blocking: call off the runtime.
pub fn local_utc_offset() -> i32 {
    static CACHE: Mutex<Option<(Instant, i32)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, offset)) = *cache
        && at.elapsed() < Duration::from_secs(60 * 60)
    {
        return offset;
    }
    let offset = std::process::Command::new("date")
        .arg("+%z")
        .stdin(Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| parse_utc_offset(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or(0);
    *cache = Some((Instant::now(), offset));
    offset
}

/// Run the custom watches that are due and fold what they report into
/// `report`. Their state (last run, baseline, the user's consent to
/// committed ones) lives in `state_path`. A watch waiting for consent, one
/// whose command is refused and one whose program is missing are reported
/// as blind, with the reason. Custom watches run whatever the project's
/// tempo: the user asked for them.
pub async fn collect_custom(
    root: &Path,
    cfg: &DoppelConfig,
    state_path: &Path,
    report: &mut WatchReport,
) {
    if cfg.watches.is_empty() {
        return;
    }
    let state = SourceState::load(state_path);
    for watch in &cfg.watches {
        let (status, reason) = watch_status(cfg, watch, &state);
        if matches!(status, SourceStatus::NeedsConsent | SourceStatus::Refused) {
            report.blind.push((watch.id(), reason.unwrap_or_default()));
        }
    }
    let due: Vec<_> = state
        .due_watches(cfg, now_ms())
        .into_iter()
        .map(|(watch, argv)| (watch.clone(), argv))
        .collect();
    let mut results = Vec::new();
    for (watch, argv) in due {
        match run_readonly(root, &argv).await {
            Ok((exit, output)) => results.push((watch, exit, output)),
            Err(why) => report.blind.push((watch.id(), why)),
        }
    }
    if results.is_empty() {
        return;
    }
    let now = now_ms();
    SourceState::update(state_path, |state| {
        for (watch, exit, output) in &results {
            report.collected.push(watch.id());
            match state.record_run(watch, *exit, output, now) {
                WatchOutcome::Failing(fact) => report.facts.push(fact),
                WatchOutcome::Changed(fact) => report.events.push(fact),
                WatchOutcome::Quiet => {}
            }
        }
    });
    debug!(
        root = %root.display(),
        ran = results.len(),
        "doppel: custom watches collected"
    );
}

/// Run one already-validated read-only command as an argv (never a
/// shell), without raum's session variables, bounded in time and output.
/// Its output is redacted before anything stores it or shows it to a
/// model. `Err` only when the program is not installed; a command that
/// could not start or did not finish is a result (`exit = None`).
pub async fn run_readonly(root: &Path, argv: &[String]) -> Result<(Option<i32>, String), String> {
    run_bounded(root, argv, COMMAND_TIMEOUT, READ_CAP).await
}

/// Bytes read from each of a command's stdout and stderr. Far more than is
/// kept (1 500 characters, after redaction), so ordinary long output is
/// read whole; a command that writes more is stopped there.
const READ_CAP: usize = 64 * 1024;

/// [`run_readonly`] with its limits as parameters. The command runs in a
/// process group of its own; the group is killed when the time is up or
/// once either stream passes `cap` bytes, so nothing is buffered without
/// bound and nothing it started is left running.
async fn run_bounded(
    root: &Path,
    argv: &[String],
    timeout: Duration,
    cap: usize,
) -> Result<(Option<i32>, String), String> {
    let (exit, text, cut) = run_bounded_raw(root, argv, timeout, cap).await?;
    Ok((exit, clip_output(&text, cut)))
}

/// [`run_bounded`] without clipping what it read: the exit code (none when
/// it was stopped), stdout (and stderr when it failed), and whether the
/// read stopped at `cap`. For callers that reduce the text themselves.
pub(super) async fn run_bounded_raw(
    root: &Path,
    argv: &[String],
    timeout: Duration,
    cap: usize,
) -> Result<(Option<i32>, String, bool), String> {
    run_bounded_raw_env(root, argv, &[], timeout, cap).await
}

/// [`run_bounded_raw`] with variables the program needs besides
/// [`AZ_ENV`] (`GOFLAGS` for a Go tool that must not touch the module).
pub(super) async fn run_bounded_raw_env(
    root: &Path,
    argv: &[String],
    env: &[(&str, &str)],
    timeout: Duration,
    cap: usize,
) -> Result<(Option<i32>, String, bool), String> {
    use super::process::{GroupKill, in_own_group, read_capped};

    let Some((program, args)) = argv.split_first() else {
        return Err("empty command".to_string());
    };
    let resolved = which::which(program).map_err(|_| format!("`{program}` is not installed"))?;
    let mut cmd = readonly_command(&resolved, program, args, root);
    cmd.envs(env.iter().copied());
    let mut child = match in_own_group(&mut cmd).spawn() {
        Ok(child) => child,
        Err(e) => return Ok((None, format!("could not run: {e}"), false)),
    };
    let mut group = GroupKill::new(&child);
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let run = async {
        let ((out, out_cut), (err, err_cut)) = tokio::join!(
            read_capped(stdout, cap, &group),
            read_capped(stderr, cap, &group)
        );
        let status = child.wait().await;
        (out, err, out_cut || err_cut, status)
    };
    let (exit, text, cut) = match tokio::time::timeout(timeout, run).await {
        Ok((out, err, cut, status)) => {
            let status = status.ok();
            if status.is_some() {
                group.disarm();
            }
            let success = status.is_some_and(|s| s.success()) && !cut;
            let mut text = String::from_utf8_lossy(&out).into_owned();
            if !success {
                text.push_str(&String::from_utf8_lossy(&err));
            }
            // Stopped at the cap: its exit code is the kill's, not its own.
            let exit = if cut {
                None
            } else {
                status.and_then(|s| s.code())
            };
            (exit, text, cut)
        }
        // Dropping `group` on the way out kills it.
        Err(_) => (
            None,
            format!("timed out after {}s", timeout.as_secs()),
            false,
        ),
    };
    Ok((exit, text, cut))
}

/// What `az` needs to run a read-only command and nothing more (plan 25
/// §3.10): it never installs an extension on demand, prints errors only and
/// no colour.
const AZ_ENV: &[(&str, &str)] = &[
    ("AZURE_EXTENSION_USE_DYNAMIC_INSTALL", "no"),
    ("AZURE_CORE_ONLY_SHOW_ERRORS", "1"),
    ("AZURE_CORE_NO_COLOR", "1"),
];

/// The process for a read-only command: `program` resolved to `resolved`,
/// in `root`, no stdin, without raum's session variables, with what its
/// program needs to stay read-only ([`AZ_ENV`]).
fn readonly_command(
    resolved: &Path,
    program: &str,
    args: &[String],
    root: &Path,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(resolved);
    cmd.args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for var in SCRUBBED_ENV {
        cmd.env_remove(var);
    }
    // By its name, so an `az` named by its path gets them too.
    if Path::new(program).file_name().and_then(|n| n.to_str()) == Some("az") {
        cmd.envs(AZ_ENV.iter().copied());
    }
    cmd
}

/// Redact, then keep the first [`WATCH_OUTPUT_CHARS`]. Output that was cut
/// at the read cap loses its last, partial line first: half a line can be
/// half a credential the redaction no longer recognises.
fn clip_output(text: &str, cut: bool) -> String {
    let whole = if cut {
        text.rfind('\n').map_or("", |at| &text[..at])
    } else {
        text
    };
    const STOPPED: &str = "\n[output too long; the command was stopped]";
    let room = if cut {
        WATCH_OUTPUT_CHARS - STOPPED.len()
    } else {
        WATCH_OUTPUT_CHARS
    };
    let mut output: String = redact_output(whole).chars().take(room).collect();
    if cut {
        output.push_str(STOPPED);
    }
    output
}

fn ok_json(out: Result<gh::GhOut, String>) -> Option<Value> {
    gh_json(out).ok()
}

/// A successful `gh` call, or why it failed in GitHub's own words
/// ("Dependabot alerts are disabled for this repository. (HTTP 403)"),
/// clipped. Shown to the user as what doppel could not see; never to a
/// model.
fn gh_ok(out: Result<gh::GhOut, String>) -> Result<gh::GhOut, String> {
    let out = out.map_err(|e| clip_reason(&e))?;
    if out.ok {
        return Ok(out);
    }
    let said = [out.stderr.as_str(), out.stdout.as_str()]
        .into_iter()
        .flat_map(str::lines)
        .map(|l| l.trim().trim_start_matches("gh: ").trim())
        .find(|l| !l.is_empty() && !l.starts_with('{'))
        .unwrap_or("GitHub did not answer (missing permission, or rate-limited)");
    Err(clip_reason(said))
}

pub(super) fn gh_json(out: Result<gh::GhOut, String>) -> Result<Value, String> {
    let out = gh_ok(out)?;
    serde_json::from_str(out.stdout.trim())
        .map_err(|_| "gh answered with something that is not JSON".to_string())
}

fn clip_reason(text: &str) -> String {
    const MAX: usize = 160;
    let redacted = redact_text(text);
    let text = redacted.trim();
    if text.chars().count() <= MAX {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(MAX).collect();
    clipped.push('…');
    clipped
}

/// Run an audit tool and parse its stdout as JSON. Audit tools exit non-zero
/// when they *find* something, so the exit status is deliberately ignored.
async fn run_json(cwd: &Path, program: &str, args: &[&str]) -> Option<Value> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let child = super::process::in_own_group(&mut cmd).spawn().ok()?;
    // npm runs its work in children of its own: a timeout stops them too.
    let mut group = super::process::GroupKill::new(&child);
    let out = tokio::time::timeout(AUDIT_TIMEOUT, child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    group.disarm();
    serde_json::from_slice(&out.stdout).ok()
}

pub fn parse_dependabot_prs(json: &Value) -> Vec<DependabotPr> {
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(|pr| {
            let checks = pr.get("statusCheckRollup");
            Some(DependabotPr {
                number: pr.get("number")?.as_u64()?,
                title: str_at(pr, &["title"]).to_string(),
                url: str_at(pr, &["url"]).to_string(),
                head_sha: str_at(pr, &["headRefOid"]).to_string(),
                mergeable: str_at(pr, &["mergeable"]) == "MERGEABLE",
                draft: pr.get("isDraft").and_then(Value::as_bool).unwrap_or(false),
                checks: rollup(checks),
                head_ref: str_at(pr, &["headRefName"]).to_string(),
                created_ms: raum_core::usage::time::parse_rfc3339_ms(str_at(pr, &["createdAt"]))
                    .and_then(|ms| u64::try_from(ms).ok())
                    .unwrap_or(0),
                conflicting: str_at(pr, &["mergeable"]) == "CONFLICTING",
                failing: failing_checks(checks),
                bot_only: written_by_dependabot(pr.get("commits")),
            })
        })
        .collect()
}

/// Every commit in `commits` (`gh pr list --json commits`) has Dependabot
/// as its only author. None listed is not "only the bot".
fn written_by_dependabot(commits: Option<&Value>) -> bool {
    let is_bot = |author: &Value| {
        str_at(author, &["login"]) == "dependabot[bot]"
            || str_at(author, &["name"]) == "dependabot[bot]"
            || str_at(author, &["email"]).ends_with("+dependabot[bot]@users.noreply.github.com")
    };
    let mut commits = commits
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .peekable();
    commits.peek().is_some()
        && commits.all(|commit| {
            let mut authors = commit
                .get("authors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .peekable();
            authors.peek().is_some() && authors.all(is_bot)
        })
}

pub(crate) fn rollup(rollup: Option<&Value>) -> Checks {
    rollup_checks(check_items(rollup))
}

fn check_items(rollup: Option<&Value>) -> impl Iterator<Item = &Value> {
    rollup.and_then(Value::as_array).into_iter().flatten()
}

/// The checks of a `statusCheckRollup` that failed, with the Actions run
/// each ran in.
pub(super) fn failing_checks(rollup: Option<&Value>) -> Vec<FailingCheck> {
    check_items(rollup)
        .filter(|item| check_failed(item))
        .map(|item| FailingCheck {
            name: match str_at(item, &["name"]) {
                "" => str_at(item, &["context"]).to_string(),
                name => name.to_string(),
            },
            run_id: maintain::run_id(match str_at(item, &["detailsUrl"]) {
                "" => str_at(item, &["targetUrl"]),
                url => url,
            }),
        })
        .collect()
}

/// A check that ended badly (the same verdicts as [`rollup_checks`]'s red).
fn check_failed(item: &Value) -> bool {
    let verdict = match str_at(item, &["conclusion"]) {
        "" => str_at(item, &["state"]),
        c => c,
    };
    matches!(
        verdict,
        "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
    )
}

/// Green needs at least one check that passed: a PR whose checks were all
/// skipped or neutral proved nothing, so it counts as having none.
fn rollup_checks<'a>(items: impl Iterator<Item = &'a Value>) -> Checks {
    let mut passed = false;
    let mut pending = false;
    for item in items {
        // CheckRun: status + conclusion. StatusContext: state.
        let verdict = match str_at(item, &["conclusion"]) {
            "" => str_at(item, &["state"]),
            c => c,
        };
        match verdict {
            "SUCCESS" => passed = true,
            "NEUTRAL" | "SKIPPED" => {}
            "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED"
            | "STARTUP_FAILURE" => return Checks::Red,
            _ => pending = true,
        }
    }
    if pending {
        Checks::Pending
    } else if passed {
        Checks::Green
    } else {
        Checks::None
    }
}

/// One aggregated fact for all open Dependabot PRs: a new PR or a changed
/// check state changes the digest and is reported once.
fn dependabot_fact(prs: &[DependabotPr]) -> Option<Fact> {
    if prs.is_empty() {
        return None;
    }
    let green = prs.iter().filter(|p| p.checks == Checks::Green).count();
    let mut detail = String::new();
    for pr in prs.iter().take(12) {
        let checks = match pr.checks {
            Checks::Green => "checks green",
            Checks::Pending => "checks pending",
            Checks::Red => "checks FAILING",
            Checks::None => "no checks",
        };
        let _ = writeln!(
            detail,
            "#{} {} — {checks} — {}",
            pr.number, pr.title, pr.url
        );
    }
    Some(Fact {
        key: format!("{WATCH_DEPENDABOT_PRS}:open"),
        watch: WATCH_DEPENDABOT_PRS.to_string(),
        summary: format!(
            "{} open Dependabot pull request{} ({green} with green checks)",
            prs.len(),
            if prs.len() == 1 { "" } else { "s" }
        ),
        detail,
        since_ms: 0,
    })
}

fn severity_rank(severity: &str) -> u8 {
    match severity.to_ascii_lowercase().as_str() {
        "critical" => 0,
        "high" => 1,
        "medium" | "moderate" => 2,
        _ => 3,
    }
}

/// Open critical and high alerts with a number: more than
/// [`MAX_FACTS_PER_WATCH`] and [`parse_security_alerts`] folds the rest
/// into the summary line.
fn severe_alerts(json: &Value) -> usize {
    json.as_array()
        .into_iter()
        .flatten()
        .filter(|a| severity_rank(str_at(a, &["security_advisory", "severity"])) <= 1)
        .filter(|a| a.get("number").and_then(Value::as_u64).is_some())
        .count()
}

/// Critical and high alerts become one fact each; the rest one summary line.
pub fn parse_security_alerts(json: &Value) -> Vec<Fact> {
    let mut alerts: Vec<&Value> = json.as_array().into_iter().flatten().collect();
    alerts.sort_by_key(|a| severity_rank(str_at(a, &["security_advisory", "severity"])));
    let mut facts = Vec::new();
    let mut lower = 0usize;
    for alert in alerts {
        let severity = str_at(alert, &["security_advisory", "severity"]);
        if severity_rank(severity) > 1 || facts.len() >= MAX_FACTS_PER_WATCH {
            lower += 1;
            continue;
        }
        let Some(number) = alert.get("number").and_then(Value::as_u64) else {
            continue;
        };
        let id = match str_at(alert, &["security_advisory", "cve_id"]) {
            "" => str_at(alert, &["security_advisory", "ghsa_id"]),
            cve => cve,
        };
        let package = str_at(alert, &["dependency", "package", "name"]);
        let patched = str_at(
            alert,
            &[
                "security_vulnerability",
                "first_patched_version",
                "identifier",
            ],
        );
        facts.push(Fact {
            key: format!("{WATCH_SECURITY_ALERTS}:{number}"),
            watch: WATCH_SECURITY_ALERTS.to_string(),
            summary: format!(
                "{severity} severity vulnerability in `{package}`: {} ({id})",
                str_at(alert, &["security_advisory", "summary"])
            ),
            detail: format!(
                "{}\n{}",
                if patched.is_empty() {
                    "no patched version yet".to_string()
                } else {
                    format!("fixed in {package} {patched}")
                },
                str_at(alert, &["html_url"])
            ),
            since_ms: 0,
        });
    }
    if lower > 0 {
        facts.push(Fact {
            key: format!("{WATCH_SECURITY_ALERTS}:lower"),
            watch: WATCH_SECURITY_ALERTS.to_string(),
            summary: format!("{lower} further open dependency alert(s) of lower severity"),
            detail: String::new(),
            since_ms: 0,
        });
    }
    facts
}

/// The newest run of each workflow on the default branch; failing ones
/// become facts. `gh run list` is newest-first.
pub fn parse_ci_runs(json: &Value, branch: &str) -> Vec<Fact> {
    failing_runs(json, branch_key, &format!("on `{branch}`"))
}

/// The same for the runs on the newest release's tag.
pub fn parse_release_runs(json: &Value, tag: &str) -> Vec<Fact> {
    failing_runs(json, release_key, &format!("on release `{tag}`"))
}

fn failing_runs(json: &Value, key: fn(&str) -> String, on: &str) -> Vec<Fact> {
    let mut seen: Vec<&str> = Vec::new();
    let mut facts = Vec::new();
    for run in json.as_array().into_iter().flatten() {
        let workflow = str_at(run, &["workflowName"]);
        // A run still in progress says nothing yet; look at the one before.
        if workflow.is_empty()
            || seen.contains(&workflow)
            || str_at(run, &["status"]) != "completed"
        {
            continue;
        }
        seen.push(workflow);
        if matches!(
            str_at(run, &["conclusion"]),
            "failure" | "timed_out" | "startup_failure"
        ) && facts.len() < MAX_FACTS_PER_WATCH
        {
            let sha: String = str_at(run, &["headSha"]).chars().take(7).collect();
            facts.push(Fact {
                key: key(workflow),
                watch: WATCH_CI.to_string(),
                summary: format!("workflow `{workflow}` is failing {on}"),
                detail: format!("at {sha}\n{}", str_at(run, &["url"])),
                since_ms: 0,
            });
        }
    }
    facts
}

/// Whether `cargo audit` found more than [`parse_cargo_audit`] reports.
fn cargo_audit_capped(json: &Value) -> bool {
    json.get("vulnerabilities")
        .and_then(|v| v.get("list"))
        .and_then(Value::as_array)
        .is_some_and(|list| list.len() > MAX_FACTS_PER_WATCH)
}

fn parse_cargo_audit(json: &Value) -> Option<Vec<Fact>> {
    json.get("vulnerabilities")?
        .get("list")?
        .as_array()?
        .iter()
        .take(MAX_FACTS_PER_WATCH)
        .map(|vuln| {
            let id = vuln.get("advisory")?.get("id")?.as_str()?;
            let package = vuln.get("package")?.get("name")?.as_str()?;
            Some(Fact {
                key: format!("{WATCH_AUDIT}:cargo:{id}:{package}"),
                watch: WATCH_AUDIT.to_string(),
                summary: format!(
                    "cargo audit: {id} in `{package}` {} — {}",
                    str_at(vuln, &["package", "version"]),
                    str_at(vuln, &["advisory", "title"])
                ),
                detail: str_at(vuln, &["advisory", "url"]).to_string(),
                since_ms: 0,
            })
        })
        .collect()
}

/// One fact when npm reports critical or high vulnerabilities.
fn parse_npm_audit(json: &Value) -> Option<Vec<Fact>> {
    let counts = json.get("metadata")?.get("vulnerabilities")?;
    let (critical, high) = (
        counts.get("critical")?.as_u64()?,
        counts.get("high")?.as_u64()?,
    );
    if critical == 0 && high == 0 {
        return Some(Vec::new());
    }
    let mut packages: Vec<&str> = json
        .get("vulnerabilities")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(_, v)| severity_rank(str_at(v, &["severity"])) <= 1)
        .map(|(name, _)| name.as_str())
        .collect();
    packages.sort_unstable();
    packages.truncate(10);
    Some(vec![Fact {
        key: format!("{WATCH_AUDIT}:npm"),
        watch: WATCH_AUDIT.to_string(),
        summary: format!("npm audit: {critical} critical and {high} high severity vulnerabilities"),
        detail: format!("affected: {}", packages.join(", ")),
        since_ms: 0,
    }])
}

/// How many pull requests wait on the user, before
/// [`parse_pull_requests`] keeps [`MAX_FACTS_PER_WATCH`] of them.
fn waiting_pull_requests(review_requested: &Value, mine: &Value) -> usize {
    let numbered = |pr: &&Value| pr.get("number").and_then(Value::as_u64).is_some();
    review_requested
        .as_array()
        .into_iter()
        .flatten()
        .filter(numbered)
        .count()
        + mine
            .as_array()
            .into_iter()
            .flatten()
            .filter(numbered)
            .filter(|pr| str_at(pr, &["reviewDecision"]) == "CHANGES_REQUESTED")
            .count()
}

/// One fact per pull request that waits on the user: a review they were
/// asked for, or changes requested on one of their own.
pub fn parse_pull_requests(review_requested: &Value, mine: &Value) -> Vec<Fact> {
    let mut facts = Vec::new();
    for pr in review_requested.as_array().into_iter().flatten() {
        let Some(number) = pr.get("number").and_then(Value::as_u64) else {
            continue;
        };
        facts.push(Fact {
            key: format!("{WATCH_PULL_REQUESTS}:review:{number}"),
            watch: WATCH_PULL_REQUESTS.to_string(),
            summary: format!(
                "pull request #{number} by {} waits for your review: {}",
                str_at(pr, &["author", "login"]),
                str_at(pr, &["title"])
            ),
            detail: str_at(pr, &["url"]).to_string(),
            // Waiting since it was opened, as far as GitHub says.
            since_ms: time_at(pr, "createdAt"),
        });
    }
    for pr in mine.as_array().into_iter().flatten() {
        let Some(number) = pr.get("number").and_then(Value::as_u64) else {
            continue;
        };
        if str_at(pr, &["reviewDecision"]) != "CHANGES_REQUESTED" {
            continue;
        }
        facts.push(Fact {
            key: format!("{WATCH_PULL_REQUESTS}:changes:{number}"),
            watch: WATCH_PULL_REQUESTS.to_string(),
            summary: format!(
                "changes were requested on your pull request #{number}: {}",
                str_at(pr, &["title"])
            ),
            detail: str_at(pr, &["url"]).to_string(),
            since_ms: 0,
        });
    }
    facts.truncate(MAX_FACTS_PER_WATCH);
    facts
}

/// `(environment, deployment id)` of the newest deployment per environment.
/// The API lists newest first.
pub fn newest_per_environment(deployments: &Value) -> Vec<(String, u64)> {
    let mut out: Vec<(String, u64)> = Vec::new();
    for d in deployments.as_array().into_iter().flatten() {
        let environment = str_at(d, &["environment"]);
        let Some(id) = d.get("id").and_then(Value::as_u64) else {
            continue;
        };
        if !environment.is_empty() && !out.iter().any(|(e, _)| e == environment) {
            out.push((environment.to_string(), id));
        }
        if out.len() >= 4 {
            break;
        }
    }
    out
}

/// A fact when the newest status of an environment's newest deployment is a
/// failure.
pub fn parse_deployment_status(environment: &str, statuses: &Value) -> Option<Fact> {
    let latest = statuses.as_array()?.first()?;
    let state = str_at(latest, &["state"]);
    matches!(state, "failure" | "error").then(|| Fact {
        key: format!("{WATCH_DEPLOYMENTS}:{environment}"),
        watch: WATCH_DEPLOYMENTS.to_string(),
        summary: format!("the latest deployment to `{environment}` ended in {state}"),
        detail: format!(
            "{}\n{}",
            str_at(latest, &["description"]),
            match str_at(latest, &["log_url"]) {
                "" => str_at(latest, &["target_url"]),
                url => url,
            }
        )
        .trim()
        .to_string(),
        // When it failed.
        since_ms: time_at(latest, "created_at"),
    })
}

/// A source's RFC 3339 date at `field`, as unix ms; 0 when absent or
/// unreadable.
fn time_at(v: &Value, field: &str) -> u64 {
    v.get(field)
        .and_then(Value::as_str)
        .and_then(raum_core::usage::time::parse_rfc3339_ms)
        .and_then(|ms| u64::try_from(ms).ok())
        .unwrap_or(0)
}

/// One aggregated fact for the open issues; a newly opened one changes the
/// digest and is reported once.
pub fn parse_issues(json: &Value) -> Option<Fact> {
    let issues = json.as_array().filter(|a| !a.is_empty())?;
    let mut detail = String::new();
    for issue in issues.iter().take(8) {
        let labels: Vec<&str> = issue
            .get("labels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|l| str_at(l, &["name"]))
            .filter(|l| !l.is_empty())
            .collect();
        let _ = writeln!(
            detail,
            "#{} {}{} — {}",
            issue.get("number").and_then(Value::as_u64).unwrap_or(0),
            str_at(issue, &["title"]),
            if labels.is_empty() {
                String::new()
            } else {
                format!(" [{}]", labels.join(", "))
            },
            str_at(issue, &["url"])
        );
    }
    Some(Fact {
        key: format!("{WATCH_ISSUES}:open"),
        watch: WATCH_ISSUES.to_string(),
        summary: format!(
            "{} open issue{}; newest: #{} {}",
            // A full page is a lower bound, not the count.
            if issues.len() >= ISSUES_LISTED {
                format!("{ISSUES_LISTED} or more")
            } else {
                issues.len().to_string()
            },
            if issues.len() == 1 { "" } else { "s" },
            issues[0].get("number").and_then(Value::as_u64).unwrap_or(0),
            str_at(&issues[0], &["title"])
        ),
        detail,
        since_ms: 0,
    })
}

/// A Dependabot PR doppel may merge under `policy`: not a draft, mergeable,
/// every check green, and a version bump within the allowed range.
pub fn can_auto_merge(pr: &DependabotPr, policy: DependabotMerge) -> bool {
    pr.checks == Checks::Green && mergeable_dependabot_bump(pr, policy)
}

fn mergeable_dependabot_bump(pr: &DependabotPr, policy: DependabotMerge) -> bool {
    !pr.draft && pr.mergeable && !pr.head_sha.is_empty() && in_merge_range(pr, policy)
}

/// Its version bump is one doppel may merge under `policy`, whatever its
/// checks and conflicts say now.
pub fn in_merge_range(pr: &DependabotPr, policy: DependabotMerge) -> bool {
    matches!(
        (policy, bump_of(&pr.title)),
        (DependabotMerge::Patch, Some(Bump::Patch))
            | (DependabotMerge::Minor, Some(Bump::Patch | Bump::Minor))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pr(number: u64, title: &str, checks: Checks) -> DependabotPr {
        DependabotPr {
            number,
            title: title.into(),
            url: format!("https://github.com/o/r/pull/{number}"),
            head_sha: "1111111111111111111111111111111111111111".into(),
            mergeable: true,
            draft: false,
            checks,
            head_ref: String::new(),
            created_ms: 0,
            conflicting: false,
            failing: Vec::new(),
            bot_only: true,
        }
    }

    #[test]
    fn an_update_counts_as_the_bots_only_while_nobody_else_wrote_a_commit() {
        let listed = |commits: Value| {
            parse_dependabot_prs(&json!([{ "number": 4, "commits": commits }]))[0].bot_only
        };
        let bot = json!({ "authors": [{
            "login": "",
            "name": "dependabot[bot]",
            "email": "49699333+dependabot[bot]@users.noreply.github.com"
        }]});
        let person =
            json!({ "authors": [{ "login": "alice", "name": "Alice", "email": "a@x.test" }]});
        assert!(listed(json!([bot.clone(), bot.clone()])));
        assert!(!listed(json!([bot.clone(), person.clone()])));
        assert!(!listed(
            json!([{ "authors": [bot["authors"][0].clone(), person["authors"][0].clone()] }])
        ));
        // Unread is not the bot's.
        assert!(!listed(json!([])));
        assert!(!listed(json!([{ "authors": [] }])));
        assert!(!parse_dependabot_prs(&json!([{ "number": 4 }]))[0].bot_only);
    }

    #[test]
    fn watch_reports_redact_standing_facts_and_transient_events() {
        let issues = parse_issues(&json!([{
            "number": 7,
            "title": "Login with API_KEY=synthetic-key",
            "url": "https://alice:synthetic-password@example.test/issues/7"
        }]))
        .unwrap();
        let mut report = WatchReport {
            facts: vec![issues],
            events: vec![Fact {
                key: "custom.health:1".into(),
                watch: "custom.health".into(),
                summary: "Health changed".into(),
                detail: "DB_PASSWORD=synthetic-db-password".into(),
                since_ms: 0,
            }],
            ..WatchReport::default()
        };
        let mut ledger = raum_core::doppel::Ledger::default();
        report.redact();
        let (fresh, _) = ledger.reconcile_facts(&[WATCH_ISSUES], &report.facts, 1);
        assert_eq!(
            ledger.facts["issues:open"].summary,
            "1 open issue; newest: #7 Login with API_KEY=[redacted]"
        );
        assert!(
            fresh[0]
                .detail
                .contains("https://[redacted]@example.test/issues/7")
        );
        assert!(!fresh[0].detail.contains("synthetic-key"));
        assert_eq!(report.events[0].detail, "DB_PASSWORD=[redacted]");
        assert_eq!(report.events[0].key, "custom.health:1");
    }

    #[test]
    fn fix_pull_requests_are_the_ones_on_recorded_or_doppel_branches() {
        use raum_core::doppel::{DoppelItem, ItemStatus, Ledger};
        let json = serde_json::json!([
            {"number": 412, "url": "u1", "state": "MERGED", "headRefName": "doppel/fix-lock-ab12cd",
             "statusCheckRollup": [{"conclusion": "SUCCESS"}]},
            {"number": 413, "url": "u2", "state": "OPEN", "headRefName": "doppel/retry-ef34ab",
             "statusCheckRollup": [{"conclusion": "FAILURE"}]},
            {"number": 9, "url": "u3", "state": "OPEN", "headRefName": "feat/other",
             "statusCheckRollup": []},
            // A fix started under a username prefix: only its recorded
            // branch makes it doppel's.
            {"number": 414, "url": "u4", "state": "MERGED",
             "headRefName": "ada/doppel/fix-it-cd34ef-00ff",
             "statusCheckRollup": [{"conclusion": "SUCCESS"}]},
            {"number": 10, "url": "u5", "state": "OPEN", "headRefName": "ada/doppel/not-ours",
             "statusCheckRollup": []},
        ]);
        let recorded = vec!["ada/doppel/fix-it-cd34ef-00ff".to_string()];
        let prs = parse_fix_prs(&json, &recorded);
        assert_eq!(
            prs.iter().map(|(b, _)| b.as_str()).collect::<Vec<_>>(),
            vec![
                "doppel/fix-lock-ab12cd",
                "doppel/retry-ef34ab",
                "ada/doppel/fix-it-cd34ef-00ff"
            ]
        );
        // Without the recorded branch the prefixed one is not followed.
        assert_eq!(parse_fix_prs(&json, &[]).len(), 2);
        // And the ledger closes the item behind it when it is merged.
        let mut ledger = Ledger {
            items: vec![DoppelItem {
                id: "cd34ef".into(),
                status: ItemStatus::Claimed,
                dispatched: true,
                fix_branch: Some(recorded[0].clone()),
                ..DoppelItem::default()
            }],
            ..Ledger::default()
        };
        let events = ledger.note_fix_prs(&prs, 1);
        assert_eq!(events.len(), 1);
        assert_eq!(ledger.items[0].status, ItemStatus::Done);
        assert_eq!(ledger.items[0].pr.as_ref().unwrap().number, 414);
        let prs = parse_fix_prs(&json, &[]);
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0].0, "doppel/fix-lock-ab12cd");
        assert_eq!(
            (prs[0].1.state.as_str(), prs[0].1.checks.as_str()),
            ("merged", "green")
        );
        assert_eq!(
            (prs[1].1.state.as_str(), prs[1].1.checks.as_str()),
            ("open", "red")
        );
    }

    #[test]
    fn a_fix_pull_request_keeps_its_title_and_size_for_the_receipt() {
        let json = json!([
            {"number": 93, "url": "u93", "state": "MERGED",
             "title": "ci: pass hook ids to the new prek action",
             "additions": 3, "deletions": 2,
             "headRefName": "doppel/fix-hooks-0001-ab12cd", "statusCheckRollup": []},
            // An older gh, or a field it left out: nothing is made up.
            {"number": 94, "url": "u94", "state": "OPEN", "title": "",
             "headRefName": "doppel/fix-lint-0001-cd34ef", "statusCheckRollup": []},
        ]);
        let prs = parse_fix_prs(&json, &[]);
        let receipt = |pr: &FixPr| (pr.title.clone(), pr.additions, pr.deletions);
        assert_eq!(
            receipt(&prs[0].1),
            (
                Some("ci: pass hook ids to the new prek action".to_string()),
                Some(3),
                Some(2)
            )
        );
        assert_eq!(receipt(&prs[1].1), (None, None, None));
        assert!(FIX_PR_FIELDS.contains("title,additions,deletions"));
    }

    #[test]
    fn a_fix_branch_is_judged_by_its_newest_pull_request() {
        // `gh pr list --head <branch>`, newest first: a second attempt's
        // open PR, then the first attempt's closed one.
        let json = json!([
            {"number": 90, "url": "u90", "state": "OPEN",
             "headRefName": "ada/doppel/fix-it-0001-cd34ef", "statusCheckRollup": []},
            {"number": 12, "url": "u12", "state": "CLOSED",
             "headRefName": "ada/doppel/fix-it-0001-cd34ef", "statusCheckRollup": []},
        ]);
        let (branch, pr) = newest_fix_pr(&json, "ada/doppel/fix-it-0001-cd34ef").unwrap();
        assert_eq!(branch, "ada/doppel/fix-it-0001-cd34ef");
        assert_eq!((pr.number, pr.state.as_str()), (90, "open"));
        // gh matches the head by name only; another branch is not this fix.
        assert!(newest_fix_pr(&json, "doppel/other-cd34ef").is_none());
        assert!(newest_fix_pr(&json!([]), "ada/doppel/fix-it-0001-cd34ef").is_none());
    }

    #[test]
    fn dependabot_prs_parse_checks_from_both_rollup_shapes() {
        let json = json!([
            { "number": 1, "title": "Bump a from 1.0.0 to 1.0.1", "url": "u1",
              "headRefOid": "1111111111111111111111111111111111111111",
              "mergeable": "MERGEABLE", "isDraft": false,
              "statusCheckRollup": [
                { "__typename": "CheckRun", "status": "COMPLETED", "conclusion": "SUCCESS" },
                { "__typename": "StatusContext", "state": "SUCCESS" } ] },
            { "number": 2, "title": "t", "url": "u2", "mergeable": "CONFLICTING",
              "statusCheckRollup": [
                { "status": "COMPLETED", "conclusion": "SUCCESS" },
                { "status": "IN_PROGRESS", "conclusion": "" } ] },
            { "number": 3, "title": "t", "url": "u3", "mergeable": "MERGEABLE",
              "statusCheckRollup": [
                { "status": "IN_PROGRESS", "conclusion": "" },
                { "status": "COMPLETED", "conclusion": "FAILURE" } ] },
            { "number": 4, "title": "t", "url": "u4", "mergeable": "MERGEABLE",
              "statusCheckRollup": [] },
            { "number": 5, "title": "t", "url": "u5", "mergeable": "MERGEABLE",
              "statusCheckRollup": [
                { "status": "COMPLETED", "conclusion": "SKIPPED" },
                { "status": "COMPLETED", "conclusion": "NEUTRAL" } ] },
            { "number": 6, "title": "t", "url": "u6", "mergeable": "MERGEABLE",
              "statusCheckRollup": [
                { "status": "COMPLETED", "conclusion": "SKIPPED" },
                { "status": "COMPLETED", "conclusion": "SUCCESS" } ] },
            { "title": "no number" }
        ]);
        let prs = parse_dependabot_prs(&json);
        assert_eq!(prs[0].head_sha, "1111111111111111111111111111111111111111");
        assert_eq!(
            prs.iter()
                .map(|p| (p.number, p.checks, p.mergeable))
                .collect::<Vec<_>>(),
            vec![
                (1, Checks::Green, true),
                (2, Checks::Pending, false),
                (3, Checks::Red, true),
                (4, Checks::None, true),
                // Only skipped and neutral checks: nothing passed.
                (5, Checks::None, true),
                (6, Checks::Green, true),
            ]
        );
        let fact = dependabot_fact(&prs[..4]).unwrap();
        assert_eq!(fact.key, "dependabot_prs:open");
        assert_eq!(
            fact.summary,
            "4 open Dependabot pull requests (1 with green checks)"
        );
        assert!(fact.detail.contains("#3 t — checks FAILING — u3"));
        assert!(dependabot_fact(&[]).is_none());
    }

    #[test]
    fn auto_merge_needs_green_mergeable_and_an_allowed_bump() {
        let mut no_head = pr(10, "Bump x from 1.0.0 to 1.0.1", Checks::Green);
        no_head.head_sha.clear();
        assert!(!can_auto_merge(&no_head, DependabotMerge::Patch));

        let mut conflicting = pr(5, "Bump e from 1.0.0 to 1.0.1", Checks::Green);
        conflicting.mergeable = false;
        let mut draft = pr(6, "Bump f from 1.0.0 to 1.0.1", Checks::Green);
        draft.draft = true;
        let prs = vec![
            pr(1, "Bump serde from 1.0.1 to 1.0.2", Checks::Green),
            pr(
                2,
                "chore(deps): bump tokio from 1.40.0 to 1.41.0",
                Checks::Green,
            ),
            pr(3, "Bump react from 18.3.1 to 19.0.0", Checks::Green),
            pr(4, "Bump d from 1.0.0 to 1.0.1", Checks::Pending),
            conflicting,
            draft,
            pr(7, "Bump the cargo group with 4 updates", Checks::Green),
            pr(8, "Bump g from 0.4.1 to 0.5.0", Checks::Green),
            pr(9, "Bump h from 1.0.0 to 1.0.1", Checks::None),
        ];
        let numbers = |policy| -> Vec<u64> {
            prs.iter()
                .filter(|pr| can_auto_merge(pr, policy))
                .map(|p| p.number)
                .collect()
        };
        assert!(numbers(DependabotMerge::Off).is_empty());
        assert_eq!(numbers(DependabotMerge::Patch), vec![1]);
        assert_eq!(numbers(DependabotMerge::Minor), vec![1, 2]);
    }

    #[test]
    fn security_alerts_split_severe_from_the_rest() {
        let json = json!([
            { "number": 7, "html_url": "https://gh/a/7",
              "security_advisory": { "severity": "medium", "summary": "m", "ghsa_id": "GHSA-m" },
              "dependency": { "package": { "name": "left-pad" } } },
            { "number": 9, "html_url": "https://gh/a/9",
              "security_advisory": { "severity": "critical", "summary": "Prototype pollution",
                                     "cve_id": "CVE-2020-8203", "ghsa_id": "GHSA-p6mc" },
              "dependency": { "package": { "name": "lodash" } },
              "security_vulnerability": { "first_patched_version": { "identifier": "4.17.19" } } },
            { "number": 8, "html_url": "https://gh/a/8",
              "security_advisory": { "severity": "high", "summary": "ReDoS", "cve_id": null,
                                     "ghsa_id": "GHSA-xxxx" },
              "dependency": { "package": { "name": "semver" } } }
        ]);
        let facts = parse_security_alerts(&json);
        assert_eq!(
            facts.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
            vec![
                "security_alerts:9",
                "security_alerts:8",
                "security_alerts:lower"
            ]
        );
        assert_eq!(
            facts[0].summary,
            "critical severity vulnerability in `lodash`: Prototype pollution (CVE-2020-8203)"
        );
        assert_eq!(facts[0].detail, "fixed in lodash 4.17.19\nhttps://gh/a/9");
        assert!(facts[1].summary.ends_with("(GHSA-xxxx)"));
        assert!(facts[1].detail.starts_with("no patched version yet"));
        assert!(facts[2].summary.starts_with("1 further"));
        assert!(parse_security_alerts(&json!([])).is_empty());
        // An error object instead of a list (alerts disabled) yields nothing.
        assert!(parse_security_alerts(&json!({ "message": "Not Found" })).is_empty());
    }

    #[test]
    fn az_checks_run_without_installing_extensions() {
        let dir = tempfile::tempdir().unwrap();
        let envs = |program: &str| -> Vec<(String, Option<String>)> {
            readonly_command(Path::new("/usr/bin/true"), program, &[], dir.path())
                .as_std()
                .get_envs()
                .map(|(k, v)| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.map(|v| v.to_string_lossy().into_owned()),
                    )
                })
                .collect()
        };
        let az = envs("az");
        for (key, value) in AZ_ENV {
            assert!(
                az.contains(&((*key).to_string(), Some((*value).to_string()))),
                "{key}"
            );
        }
        // raum's session variables are removed for every program.
        assert!(az.contains(&(SCRUBBED_ENV[0].to_string(), None)));
        assert!(!envs("kubectl").iter().any(|(k, _)| k.starts_with("AZURE_")));
    }

    /// Log reads and the workspace lookup run through the raw runner: `az`
    /// gets the same environment there, so it never installs an extension
    /// on its own, and a missing one is a reason.
    #[tokio::test]
    async fn raw_az_runs_never_install_an_extension() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let az = dir.path().join("az");
        std::fs::write(
            &az,
            "#!/bin/sh\necho \"$AZURE_EXTENSION_USE_DYNAMIC_INSTALL $AZURE_CORE_NO_COLOR \
             $AZURE_CORE_ONLY_SHOW_ERRORS\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&az, std::fs::Permissions::from_mode(0o755)).unwrap();
        let argv = vec![az.to_string_lossy().into_owned()];
        let (exit, out, cut) = run_bounded_raw(dir.path(), &argv, Duration::from_secs(5), 1024)
            .await
            .unwrap();
        assert_eq!((exit, out.trim(), cut), (Some(0), "no 1 1", false));
        // What az says when the extension is not there (azure-cli 2.81.0,
        // dynamic installs off) is a reason the owner can act on.
        let query = ["az", "monitor", "app-insights", "query"].map(String::from);
        let said = "ERROR: 'app-insights' is misspelled or not recognized by the system.\nIf the \
                    command is from an extension, please make sure the corresponding extension \
                    is installed.";
        assert_eq!(
            raum_core::doppel::knowledge::failure_reason(&query, Some(2), said),
            "it needs the az extension application-insights; `az extension add -n \
             application-insights` installs it"
        );
    }

    #[tokio::test]
    async fn a_watch_command_is_bounded_in_output_and_in_time_with_all_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let argv = |a: &[&str]| a.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        // Ordinary output is read whole and keeps its exit code.
        let (exit, out) = run_bounded(
            dir.path(),
            &argv(&["echo", "ok"]),
            Duration::from_secs(5),
            1024,
        )
        .await
        .unwrap();
        assert_eq!((exit, out.trim()), (Some(0), "ok"));
        // An endless writer is stopped at the cap, not buffered for 20 s.
        let started = Instant::now();
        let (exit, out) = run_bounded(dir.path(), &argv(&["yes"]), Duration::from_secs(20), 4096)
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(exit, None);
        assert!(out.chars().count() <= WATCH_OUTPUT_CHARS);
        assert!(out.ends_with("the command was stopped]"), "{out}");
        // Out of time: the whole group goes, what it started included.
        let pidfile = dir.path().join("pid");
        let script = format!("sleep 60 & echo $! > '{}'; wait", pidfile.display());
        let (exit, out) = run_bounded(
            dir.path(),
            &argv(&["sh", "-c", &script]),
            Duration::from_millis(500),
            4096,
        )
        .await
        .unwrap();
        assert_eq!(exit, None);
        assert!(out.starts_with("timed out"), "{out}");
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(super::super::process::gone_soon(pid));
    }

    #[test]
    fn a_full_page_of_security_alerts_clears_nothing() {
        let alert = |n: usize, severity: &str| json!({ "number": n, "security_advisory": { "severity": severity } });
        // A page that is not full is every open alert: what is gone is gone.
        let some = json!([alert(1, "critical"), alert(2, "low")]);
        let polled = security_alerts_polled(&some);
        assert_eq!(polled.incomplete, None);
        assert_eq!(polled.facts.len(), 2);
        // A full page is not: the critical alert on page two must not read
        // as fixed, so the watch reports what it saw and clears nothing.
        let full: Vec<Value> = (0..ALERTS_LISTED).map(|n| alert(n, "low")).collect();
        let polled = security_alerts_polled(&Value::Array(full));
        assert!(polled.incomplete.is_some());
        let mut report = WatchReport::default();
        report.record_poll(WATCH_SECURITY_ALERTS, polled);
        assert!(report.collected.is_empty());
        assert_eq!(report.blind[0].0, WATCH_SECURITY_ALERTS);
        assert_eq!(report.facts.len(), 1, "the lower-severity count");
    }

    #[test]
    fn ci_reports_the_newest_completed_run_per_workflow() {
        let json = json!([
            { "workflowName": "ci", "status": "in_progress", "conclusion": "", "url": "u0" },
            { "workflowName": "ci", "status": "completed", "conclusion": "failure",
              "url": "u1", "headSha": "abcdef1234" },
            { "workflowName": "ci", "status": "completed", "conclusion": "success", "url": "u2" },
            { "workflowName": "release", "status": "completed", "conclusion": "success" },
            { "workflowName": "release", "status": "completed", "conclusion": "failure" },
            { "workflowName": "docs", "status": "completed", "conclusion": "cancelled" }
        ]);
        let facts = parse_ci_runs(&json, "main");
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].key, "ci:ci");
        assert_eq!(facts[0].summary, "workflow `ci` is failing on `main`");
        assert_eq!(facts[0].detail, "at abcdef1\nu1");
    }

    /// Step 1.10: a workflow that failed on the newest release is reported
    /// apart from the default branch, and a later release that passes
    /// clears it.
    #[test]
    fn ci_reports_a_workflow_that_failed_on_the_newest_release() {
        let broke = json!([
            { "workflowName": "release", "status": "completed", "conclusion": "failure",
              "url": "u9", "headSha": "1234567abc" },
            { "workflowName": "ci", "status": "completed", "conclusion": "success" }
        ]);
        let facts = parse_release_runs(&broke, "v1.3.0");
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].key, "ci:release@release");
        assert_eq!(
            facts[0].summary,
            "workflow `release` is failing on release `v1.3.0`"
        );
        assert_eq!(facts[0].detail, "at 1234567\nu9");
        assert_eq!(
            ci_judged(&broke, &facts, release_key),
            ["ci:release@release", "ci:ci@release"]
        );
        let fixed = json!([
            { "workflowName": "release", "status": "completed", "conclusion": "success" }
        ]);
        assert!(parse_release_runs(&fixed, "v1.3.1").is_empty());
        assert_eq!(ci_judged(&fixed, &[], release_key), ["ci:release@release"]);
    }

    #[test]
    fn ci_judges_only_the_workflows_its_window_shows() {
        let runs = json!([
            { "workflowName": "ci", "status": "completed", "conclusion": "success" },
            { "workflowName": "lint", "status": "completed", "conclusion": "failure" },
            { "workflowName": "deploy", "status": "in_progress", "conclusion": "" }
        ]);
        let facts = parse_ci_runs(&runs, "main");
        assert_eq!(
            ci_judged(&runs, &facts, branch_key),
            vec!["ci:ci".to_string(), "ci:lint".to_string()],
            "deploy has no finished run here; nightly is not in the window at all"
        );
        // A failure that was not reported (past the cap) is not judged over.
        assert_eq!(ci_judged(&runs, &[], branch_key), vec!["ci:ci".to_string()]);
        let mut report = WatchReport::default();
        report.record_poll(
            WATCH_CI,
            Polled {
                judged: Some(ci_judged(&runs, &facts, branch_key)),
                facts,
                ..Polled::default()
            },
        );
        assert!(report.collected.is_empty(), "never cleared wholesale");
        assert_eq!(report.judged[0].0, WATCH_CI);
        assert_eq!(report.facts.len(), 1);
    }

    #[test]
    fn pull_requests_report_reviews_wanted_and_changes_requested() {
        let waiting = json!([
            { "number": 31, "title": "Add cache", "url": "u31", "author": { "login": "kim" } }
        ]);
        let mine = json!([
            { "number": 40, "title": "Fix retry", "url": "u40", "reviewDecision": "CHANGES_REQUESTED" },
            { "number": 41, "title": "Docs", "url": "u41", "reviewDecision": "APPROVED" },
            { "number": 42, "title": "WIP", "url": "u42", "reviewDecision": "" }
        ]);
        let facts = parse_pull_requests(&waiting, &mine);
        assert_eq!(
            facts.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
            vec!["pull_requests:review:31", "pull_requests:changes:40"]
        );
        assert_eq!(
            facts[0].summary,
            "pull request #31 by kim waits for your review: Add cache"
        );
        assert_eq!(
            facts[1].summary,
            "changes were requested on your pull request #40: Fix retry"
        );
        assert!(parse_pull_requests(&json!([]), &json!([])).is_empty());
    }

    #[test]
    fn deployments_report_only_a_failing_newest_status_per_environment() {
        let list = json!([
            { "id": 9, "environment": "production" },
            { "id": 8, "environment": "preview" },
            { "id": 7, "environment": "production" },
            { "environment": "broken" }
        ]);
        assert_eq!(
            newest_per_environment(&list),
            vec![("production".to_string(), 9), ("preview".to_string(), 8)]
        );
        let failed = json!([
            { "state": "failure", "description": "Health check timed out", "log_url": "https://logs/9" },
            { "state": "in_progress" }
        ]);
        let fact = parse_deployment_status("production", &failed).unwrap();
        assert_eq!(fact.key, "deployments:production");
        assert_eq!(
            fact.summary,
            "the latest deployment to `production` ended in failure"
        );
        assert_eq!(fact.detail, "Health check timed out\nhttps://logs/9");
        assert!(parse_deployment_status("preview", &json!([{ "state": "success" }])).is_none());
        assert!(parse_deployment_status("preview", &json!([])).is_none());
    }

    #[test]
    fn parse_pull_requests_reads_created_at() {
        let waiting = json!([
            { "number": 31, "title": "Add cache", "url": "u31", "author": { "login": "kim" },
              "createdAt": "2026-12-01T09:30:00Z" },
            { "number": 32, "title": "No date", "url": "u32", "author": { "login": "kim" } }
        ]);
        let mine = json!([
            { "number": 40, "title": "Fix retry", "url": "u40",
              "reviewDecision": "CHANGES_REQUESTED", "createdAt": "2026-11-01T00:00:00Z" }
        ]);
        let facts = parse_pull_requests(&waiting, &mine);
        assert_eq!(facts[0].since_ms, 1_796_117_400_000);
        assert_eq!(facts[1].since_ms, 0, "no date given");
        // Changes were requested later than the pull request was opened:
        // its opening date would say the wrong thing.
        assert_eq!(facts[2].key, "pull_requests:changes:40");
        assert_eq!(facts[2].since_ms, 0);
    }

    #[test]
    fn deployment_status_carries_date() {
        let failed = json!([
            { "state": "error", "description": "Crashed", "created_at": "2026-12-03T22:00:00Z" }
        ]);
        let fact = parse_deployment_status("production", &failed).unwrap();
        assert_eq!(fact.since_ms, 1_796_335_200_000);
        let undated = json!([{ "state": "failure", "created_at": "yesterday" }]);
        assert_eq!(
            parse_deployment_status("production", &undated)
                .unwrap()
                .since_ms,
            0
        );
    }

    #[test]
    fn issues_are_one_aggregated_fact_led_by_the_newest() {
        let json = json!([
            { "number": 12, "title": "Crash on resize", "url": "u12",
              "labels": [{ "name": "bug" }, { "name": "p1" }] },
            { "number": 11, "title": "Typo", "url": "u11", "labels": [] }
        ]);
        let fact = parse_issues(&json).unwrap();
        assert_eq!(fact.key, "issues:open");
        assert_eq!(fact.summary, "2 open issues; newest: #12 Crash on resize");
        assert!(
            fact.detail
                .starts_with("#12 Crash on resize [bug, p1] — u12\n#11 Typo — u11")
        );
        assert!(parse_issues(&json!([])).is_none());
        // A full page (tauri-apps/tauri had 1304 open) is not "50 issues".
        let page: Vec<Value> = (0..ISSUES_LISTED)
            .map(|n| json!({ "number": 100 - n, "title": "t", "url": "u" }))
            .collect();
        assert!(
            parse_issues(&Value::Array(page))
                .unwrap()
                .summary
                .starts_with("50 or more open issues; newest: #100")
        );
    }

    #[test]
    fn every_polled_source_is_registered_and_github_ones_are_marked() {
        use raum_core::doppel::sources::BUILTIN_SOURCES;
        for source in POLLED {
            let meta = builtin_source(source.id).expect("registered");
            assert_ne!(meta.feed, Feed::Internal, "{} is polled", source.id);
        }
        // Every built-in that is polled has a poller, and only those.
        let polled: Vec<&str> = POLLED.iter().map(|s| s.id).collect();
        for meta in BUILTIN_SOURCES {
            assert_eq!(
                polled.contains(&meta.id),
                meta.feed != Feed::Internal,
                "{}",
                meta.id
            );
        }
        assert!(needs_github(WATCH_CI) && !needs_github(WATCH_AUDIT));
    }

    #[test]
    fn a_failed_gh_call_says_why_in_githubs_words() {
        let failed = |stderr: &str, stdout: &str| {
            Ok(gh::GhOut {
                stdout: stdout.into(),
                stderr: stderr.into(),
                ok: false,
            })
        };
        // What `gh api …/dependabot/alerts` really answered on this repo.
        assert_eq!(
            gh_json(failed(
                "gh: Dependabot alerts are disabled for this repository. (HTTP 403)",
                r#"{"message":"Dependabot alerts are disabled for this repository.","status":"403"}"#,
            ))
            .unwrap_err(),
            "Dependabot alerts are disabled for this repository. (HTTP 403)"
        );
        assert_eq!(
            gh_json(failed("", "")).unwrap_err(),
            "GitHub did not answer (missing permission, or rate-limited)"
        );
        assert!(
            gh_json(Err("gh api x timed out after 20s".into()))
                .unwrap_err()
                .contains("timed out")
        );
        let long = "x".repeat(400);
        assert_eq!(gh_json(failed(&long, "")).unwrap_err().chars().count(), 161);
        let ok = Ok(gh::GhOut {
            stdout: "[1]".into(),
            stderr: String::new(),
            ok: true,
        });
        assert_eq!(gh_json(ok).unwrap(), serde_json::json!([1]));
    }

    #[tokio::test]
    async fn custom_watches_that_may_not_run_say_why_and_never_run() {
        use raum_core::config::{CustomWatch, SourceOrigin};
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("sources.json");
        let cfg = DoppelConfig {
            watches: vec![
                CustomWatch {
                    name: "shell".into(),
                    command: "sh -c ls".into(),
                    origin: SourceOrigin::Project,
                    ..CustomWatch::default()
                },
                CustomWatch {
                    name: "committed".into(),
                    command: "fly status -a web".into(),
                    origin: SourceOrigin::Repo,
                    ..CustomWatch::default()
                },
            ],
            ..DoppelConfig::default()
        };
        let mut report = WatchReport::default();
        collect_custom(dir.path(), &cfg, &state, &mut report).await;
        assert!(report.collected.is_empty(), "nothing ran");
        let blind: std::collections::BTreeMap<_, _> = report.blind.into_iter().collect();
        assert!(blind["custom.shell"].contains("not an operations CLI"));
        assert!(blind["custom.committed"].contains("waits for you"));
        assert!(!state.exists(), "nothing to remember");
    }

    #[tokio::test]
    async fn the_shared_runner_runs_an_argv_and_caps_its_output() {
        // `git` is not a probe program, but the runner itself only runs
        // what it is given: validation is the caller's job.
        let dir = tempfile::tempdir().unwrap();
        let (exit, output) = run_readonly(dir.path(), &["git".into(), "--version".into()])
            .await
            .unwrap();
        assert_eq!(exit, Some(0));
        assert!(output.starts_with("git version"));
        assert!(
            run_readonly(dir.path(), &["no-such-program-raum".into()])
                .await
                .unwrap_err()
                .contains("not installed")
        );
    }

    /// Polls the built-in watches read-only against a real repository with
    /// the user's own `gh` (and audit tools), runs two custom watches once,
    /// and prints everything that came back.
    /// `RAUM_DOPPEL_WATCHES=/path/to/repo cargo test -p raum live_watches -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "polls GitHub with the user's gh; set RAUM_DOPPEL_WATCHES"]
    async fn live_watches_against_a_real_repository() {
        use raum_core::config::{CustomWatch, SourceOrigin};
        let Ok(root) = std::env::var("RAUM_DOPPEL_WATCHES") else {
            eprintln!("set RAUM_DOPPEL_WATCHES=/path/to/a/github/checkout");
            return;
        };
        let root = std::path::PathBuf::from(root);
        let started = Instant::now();
        let report = collect(&root, |_| false).await;
        println!(
            "built-in watches in {:.1?}\ncollected: {:?}\nblind: {:?}\ndependabot PRs: {}",
            started.elapsed(),
            report.collected,
            report.blind,
            report.dependabot.len()
        );
        for fact in &report.facts {
            println!(
                "- [{}] {}\n    {}",
                fact.key,
                fact.summary,
                fact.detail.trim().replace('\n', "\n    ")
            );
        }
        println!("doppel fix PRs: {:?}", fix_prs(&root, &[], true).await);
        let status = gh::status().await;
        assert!(status.installed, "gh is not installed");
        for source in POLLED.iter().filter(|s| needs_github(s.id)) {
            assert!(
                report.collected.iter().any(|c| c == source.id)
                    || report.judged.iter().any(|(j, _)| j == source.id)
                    || report.blind.iter().any(|(b, _)| b == source.id),
                "{} neither ran nor said why",
                source.id
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("sources.json");
        let cfg = DoppelConfig {
            watches: vec![
                CustomWatch {
                    name: "recent runs".into(),
                    command: "gh run list --limit 3".into(),
                    report: "change".into(),
                    origin: SourceOrigin::Project,
                    ..CustomWatch::default()
                },
                CustomWatch {
                    name: "unreachable health".into(),
                    command: "curl -fsS -m 3 https://raum-doppel-live-test.invalid/healthz".into(),
                    origin: SourceOrigin::Project,
                    ..CustomWatch::default()
                },
            ],
            ..DoppelConfig::default()
        };
        let mut custom = WatchReport::default();
        collect_custom(&root, &cfg, &state, &mut custom).await;
        println!(
            "\ncustom collected: {:?}\ncustom blind: {:?}",
            custom.collected, custom.blind
        );
        for fact in custom.facts.iter().chain(&custom.events) {
            println!("- [{}] {}\n    {}", fact.key, fact.summary, fact.detail);
        }
        let saved = SourceState::load(&state);
        for (id, run) in &saved.watches {
            println!(
                "state {id}: exit {:?}, {} chars of output",
                run.last_exit,
                run.output.len()
            );
        }
        assert_eq!(custom.collected.len(), 2, "both custom watches ran");
        assert!(
            custom
                .facts
                .iter()
                .any(|f| f.key == "custom.unreachable-health:failing"),
            "a failing health check is a standing fact"
        );

        // Optionally the parsers on a busier public repository's real
        // payloads (read-only `-R` queries): `RAUM_DOPPEL_WATCHES_SAMPLE=owner/repo`.
        let Ok(sample) = std::env::var("RAUM_DOPPEL_WATCHES_SAMPLE") else {
            return;
        };
        let fetch = |args: Vec<String>| {
            let root = root.clone();
            async move {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                gh_json(gh::run(&root, &args).await)
            }
        };
        let r = |extra: &[&str]| {
            let mut args: Vec<String> = extra.iter().map(|s| (*s).to_string()).collect();
            args.extend(["-R".to_string(), sample.clone()]);
            args
        };
        let issues = fetch(r(&[
            "issue",
            "list",
            "--state",
            "open",
            "--limit",
            "20",
            "--json",
            "number,title,url,author,labels",
        ]))
        .await
        .expect("issues");
        println!(
            "\n{sample} issues → {:?}",
            parse_issues(&issues).map(|f| f.summary)
        );
        let branch = fetch(r(&[
            "repo",
            "view",
            "--json",
            "defaultBranchRef",
            "-q",
            ".defaultBranchRef.name",
        ]))
        .await;
        // `-q` prints a bare name, which is not JSON: read it raw instead.
        let branch = match branch {
            Ok(v) => v.as_str().unwrap_or("main").to_string(),
            Err(_) => gh::run(
                &root,
                &[
                    "repo",
                    "view",
                    &sample,
                    "--json",
                    "defaultBranchRef",
                    "-q",
                    ".defaultBranchRef.name",
                ],
            )
            .await
            .map(|o| o.stdout.trim().to_string())
            .unwrap_or_default(),
        };
        let runs = fetch(r(&[
            "run",
            "list",
            "--branch",
            &branch,
            "--limit",
            "30",
            "--json",
            "workflowName,status,conclusion,url,headSha",
        ]))
        .await
        .expect("runs");
        println!(
            "{sample} CI on `{branch}` ({} runs) → {:?}",
            runs.as_array().map_or(0, Vec::len),
            parse_ci_runs(&runs, &branch)
                .iter()
                .map(|f| &f.summary)
                .collect::<Vec<_>>()
        );
        let bots = fetch(r(&[
            "pr",
            "list",
            "--author",
            "app/dependabot",
            "--state",
            "open",
            "--limit",
            "30",
            "--json",
            "number,title,url,mergeable,isDraft,statusCheckRollup",
        ]))
        .await
        .expect("dependabot prs");
        let prs = parse_dependabot_prs(&bots);
        println!(
            "{sample} dependabot → {:?}\n  patch-mergeable: {:?}",
            dependabot_fact(&prs).map(|f| f.summary),
            prs.iter()
                .filter(|pr| can_auto_merge(pr, DependabotMerge::Patch))
                .map(|p| p.number)
                .collect::<Vec<_>>()
        );
        let deployments = fetch(vec![
            "api".into(),
            format!("repos/{sample}/deployments?per_page=15"),
        ])
        .await
        .expect("deployments");
        for (environment, id) in newest_per_environment(&deployments) {
            let statuses = fetch(vec![
                "api".into(),
                format!("repos/{sample}/deployments/{id}/statuses?per_page=1"),
            ])
            .await
            .expect("statuses");
            println!(
                "{sample} deployment `{environment}` → {:?}",
                parse_deployment_status(&environment, &statuses).map(|f| f.summary)
            );
        }
    }

    #[test]
    fn audits_parse_cargo_and_npm_reports() {
        let cargo = json!({ "vulnerabilities": { "count": 1, "list": [
            { "advisory": { "id": "RUSTSEC-2024-0001", "title": "Use after free",
                            "url": "https://rustsec.org/x" },
              "package": { "name": "foo", "version": "0.1.2" } } ] } });
        let facts = parse_cargo_audit(&cargo).unwrap();
        assert_eq!(facts[0].key, "audit:cargo:RUSTSEC-2024-0001:foo");
        assert_eq!(
            facts[0].summary,
            "cargo audit: RUSTSEC-2024-0001 in `foo` 0.1.2 — Use after free"
        );
        assert_eq!(
            parse_cargo_audit(&json!({ "vulnerabilities": { "list": [] } })),
            Some(Vec::new())
        );

        let npm = json!({
            "metadata": { "vulnerabilities": { "critical": 1, "high": 2, "moderate": 5 } },
            "vulnerabilities": {
                "zlib": { "severity": "high" }, "axios": { "severity": "critical" },
                "minor-thing": { "severity": "moderate" } } });
        let facts = parse_npm_audit(&npm).unwrap();
        assert_eq!(
            facts[0].summary,
            "npm audit: 1 critical and 2 high severity vulnerabilities"
        );
        assert_eq!(facts[0].detail, "affected: axios, zlib");
        let clean = json!({ "metadata": { "vulnerabilities": { "moderate": 3, "high": 0, "critical": 0 } } });
        assert_eq!(parse_npm_audit(&clean), Some(Vec::new()));
        assert!(parse_cargo_audit(&json!({ "error": "db unavailable" })).is_none());
        assert!(parse_npm_audit(&json!({ "error": { "code": "EAUDIT" } })).is_none());
    }

    #[test]
    fn partial_audits_add_reports_and_preserve_findings_until_both_scanners_complete() {
        let mut ledger = raum_core::doppel::Ledger::default();
        let cargo = parse_cargo_audit(&json!({ "vulnerabilities": { "list": [
            { "advisory": { "id": "RUSTSEC-test" }, "package": { "name": "cargo-dep" } }
        ] } }))
        .unwrap();
        let cargo_key = cargo[0].key.clone();
        ledger.reconcile_facts(&[WATCH_AUDIT], &cargo, 1);
        let npm = parse_npm_audit(&json!({
            "metadata": { "vulnerabilities": { "critical": 0, "high": 1 } }
        }));
        let mut report = WatchReport::default();
        report.record_poll(
            WATCH_AUDIT,
            audit_reports(vec![("cargo audit", None), ("npm audit", npm)]).unwrap(),
        );
        assert!(report.collected.is_empty());
        assert_eq!(report.blind[0].0, WATCH_AUDIT);
        let (fresh, cleared) = ledger.reconcile_facts(&[], &report.facts, 2);
        assert_eq!(fresh[0].key, "audit:npm");
        assert!(cleared.is_empty());
        assert!(ledger.facts.contains_key(&cargo_key));

        let mut report = WatchReport::default();
        report.record_poll(
            WATCH_AUDIT,
            audit_reports(vec![
                ("cargo audit", Some(Vec::new())),
                ("npm audit", Some(Vec::new())),
            ])
            .unwrap(),
        );
        assert!(report.blind.is_empty());
        let collected: Vec<&str> = report.collected.iter().map(String::as_str).collect();
        let (_, cleared) = ledger.reconcile_facts(&collected, &report.facts, 3);
        assert_eq!(cleared.len(), 2);
        assert!(ledger.facts.is_empty());
    }
}
