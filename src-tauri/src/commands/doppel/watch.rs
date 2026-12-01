//! Doppel's watches: cheap, model-free collectors that turn connected
//! services into [`Fact`]s on every heartbeat.
//!
//! Together with the session journal and the ideas look they cover the
//! lifecycle from review to the running system:
//!
//! | Stage   | Watch             | Source                                          |
//! |---------|-------------------|-------------------------------------------------|
//! | review  | `pull_requests`   | `gh pr list` — review requested / changes asked |
//! | ship    | `ci`              | `gh run list` on the default branch             |
//! | ship    | `dependabot_prs`  | `gh pr list --author app/dependabot`            |
//! | ship    | `security_alerts` | `gh api repos/{owner}/{repo}/dependabot/alerts` |
//! | ship    | `audit`           | `cargo audit` / `npm audit`, when installed     |
//! | operate | `deployments`     | `gh api repos/{owner}/{repo}/deployments`       |
//! | operate | `issues`          | `gh issue list`                                 |
//!
//! Everything goes through CLIs the user already installed and
//! authenticated; raum opens no connection of its own. A watch that cannot
//! run (no `gh`, alerts disabled, tool missing) is simply left out of
//! [`WatchReport::collected`], so its earlier facts are not mistaken for
//! "cleared".
//!
//! Parsing is split from collection so it can be tested on recorded JSON.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use raum_core::config::DependabotMerge;
use raum_core::doppel::{
    Fact, FixPr, WATCH_AUDIT, WATCH_CI, WATCH_DEPENDABOT_PRS, WATCH_DEPLOYMENTS, WATCH_ISSUES,
    WATCH_PULL_REQUESTS, WATCH_SECURITY_ALERTS,
};
use serde_json::Value;
use tracing::debug;

use crate::commands::github::gh;

const AUDIT_TIMEOUT: Duration = Duration::from_secs(90);
/// Individual facts per watch; the rest is folded into one summary line.
const MAX_FACTS_PER_WATCH: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checks {
    Green,
    Pending,
    Red,
    /// The PR has no checks at all — never treated as green.
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependabotPr {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub mergeable: bool,
    pub draft: bool,
    pub checks: Checks,
}

#[derive(Debug, Clone, Default)]
pub struct WatchReport {
    /// Watches that actually ran this beat.
    pub collected: Vec<&'static str>,
    /// Watches that were meant to run and could not, with the reason in
    /// words for the user. "Nothing to report" must never be said about
    /// something Doppel could not see.
    pub blind: Vec<(&'static str, &'static str)>,
    pub facts: Vec<Fact>,
    pub dependabot: Vec<DependabotPr>,
}

/// Pull requests on Doppel's fix branches (`doppel/…`), open or not, as
/// `(branch, pull request)`. `None` when GitHub could not be asked.
pub async fn fix_prs(root: &Path) -> Option<Vec<(String, FixPr)>> {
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
            "number,url,state,headRefName,statusCheckRollup",
        ],
    )
    .await;
    Some(parse_fix_prs(&ok_json(out)?))
}

pub fn parse_fix_prs(json: &Value) -> Vec<(String, FixPr)> {
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(|pr| {
            let branch = str_at(pr, &["headRefName"]);
            if !branch.starts_with("doppel/") {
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
                },
            ))
        })
        .collect()
}

/// The watches read from GitHub through `gh`.
const GITHUB_WATCHES: &[&str] = &[
    WATCH_PULL_REQUESTS,
    WATCH_CI,
    WATCH_DEPENDABOT_PRS,
    WATCH_SECURITY_ALERTS,
    WATCH_DEPLOYMENTS,
    WATCH_ISSUES,
];

/// Run every watch that is not muted. Never fails; a watch that cannot run
/// contributes nothing.
pub async fn collect(root: &Path, muted: impl Fn(&str) -> bool) -> WatchReport {
    let mut report = WatchReport::default();
    let gh_status = gh::status().await;
    let github = gh_status.installed && !gh_status.hosts.is_empty();

    if github && !muted(WATCH_DEPENDABOT_PRS) {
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
                "number,title,url,mergeable,isDraft,statusCheckRollup",
            ],
        )
        .await;
        if let Some(prs) = ok_json(out).as_ref().map(parse_dependabot_prs) {
            report.collected.push(WATCH_DEPENDABOT_PRS);
            report.facts.extend(dependabot_fact(&prs));
            report.dependabot = prs;
        }
    }

    if github && !muted(WATCH_SECURITY_ALERTS) {
        let out = gh::run(
            root,
            &[
                "api",
                "repos/{owner}/{repo}/dependabot/alerts?state=open&per_page=50",
            ],
        )
        .await;
        // 403/404 (alerts disabled, no permission) → watch did not run.
        if let Some(json) = ok_json(out) {
            report.collected.push(WATCH_SECURITY_ALERTS);
            report.facts.extend(parse_security_alerts(&json));
        }
    }

    if github && !muted(WATCH_CI) {
        let branch = gh::run(
            root,
            &[
                "repo",
                "view",
                "--json",
                "defaultBranchRef",
                "-q",
                ".defaultBranchRef.name",
            ],
        )
        .await
        .ok()
        .filter(|o| o.ok)
        .map(|o| o.stdout.trim().to_string())
        .filter(|b| !b.is_empty());
        if let Some(branch) = branch {
            let out = gh::run(
                root,
                &[
                    "run",
                    "list",
                    "--branch",
                    &branch,
                    "--limit",
                    "30",
                    "--json",
                    "workflowName,status,conclusion,url,headSha",
                ],
            )
            .await;
            if let Some(json) = ok_json(out) {
                report.collected.push(WATCH_CI);
                report.facts.extend(parse_ci_runs(&json, &branch));
            }
        }
    }

    if github && !muted(WATCH_PULL_REQUESTS) {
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
                "number,title,url,author",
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
        if let (Some(waiting), Some(mine)) = (ok_json(waiting), ok_json(mine)) {
            report.collected.push(WATCH_PULL_REQUESTS);
            report.facts.extend(parse_pull_requests(&waiting, &mine));
        }
    }

    if github && !muted(WATCH_DEPLOYMENTS) {
        let list = gh::run(
            root,
            &["api", "repos/{owner}/{repo}/deployments?per_page=15"],
        )
        .await;
        if let Some(list) = ok_json(list) {
            // Newest deployment per environment; one status call each. The
            // watch only counts as having run when every one of them
            // answered — otherwise a rate-limited call would make a known
            // failure look cleared.
            let mut facts = Vec::new();
            let mut complete = true;
            for (environment, id) in newest_per_environment(&list) {
                let path = format!("repos/{{owner}}/{{repo}}/deployments/{id}/statuses?per_page=1");
                match ok_json(gh::run(root, &["api", &path]).await) {
                    Some(statuses) => {
                        facts.extend(parse_deployment_status(&environment, &statuses));
                    }
                    None => complete = false,
                }
            }
            if complete {
                report.collected.push(WATCH_DEPLOYMENTS);
                report.facts.extend(facts);
            }
        }
    }

    if github && !muted(WATCH_ISSUES) {
        let out = gh::run(
            root,
            &[
                "issue",
                "list",
                "--state",
                "open",
                "--limit",
                "20",
                "--json",
                "number,title,url,author,labels",
            ],
        )
        .await;
        if let Some(json) = ok_json(out) {
            report.collected.push(WATCH_ISSUES);
            report.facts.extend(parse_issues(&json));
        }
    }

    if !muted(WATCH_AUDIT) {
        let mut ran = false;
        if root.join("Cargo.lock").is_file() && which::which("cargo-audit").is_ok() {
            if let Some(json) = run_json(root, "cargo", &["audit", "--json"]).await {
                ran = true;
                report.facts.extend(parse_cargo_audit(&json));
            }
        }
        if root.join("package-lock.json").is_file() && which::which("npm").is_ok() {
            if let Some(json) = run_json(root, "npm", &["audit", "--json"]).await {
                ran = true;
                report.facts.extend(parse_npm_audit(&json));
            }
        }
        if ran {
            report.collected.push(WATCH_AUDIT);
        }
    }

    let why = if !gh_status.installed {
        "the gh CLI is not installed"
    } else if gh_status.hosts.is_empty() {
        "gh is not signed in"
    } else {
        "GitHub did not answer (missing permission, or rate-limited)"
    };
    for watch in GITHUB_WATCHES {
        if !muted(watch) && !report.collected.contains(watch) {
            report.blind.push((watch, why));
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

fn ok_json(out: Result<gh::GhOut, String>) -> Option<Value> {
    let out = out.ok().filter(|o| o.ok)?;
    serde_json::from_str(out.stdout.trim()).ok()
}

/// Run an audit tool and parse its stdout as JSON. Audit tools exit non-zero
/// when they *find* something, so the exit status is deliberately ignored.
async fn run_json(cwd: &Path, program: &str, args: &[&str]) -> Option<Value> {
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(AUDIT_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    serde_json::from_slice(&out.stdout).ok()
}

fn str_at<'a>(v: &'a Value, path: &[&str]) -> &'a str {
    path.iter()
        .try_fold(v, |v, key| v.get(key))
        .and_then(Value::as_str)
        .unwrap_or("")
}

pub fn parse_dependabot_prs(json: &Value) -> Vec<DependabotPr> {
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(|pr| {
            Some(DependabotPr {
                number: pr.get("number")?.as_u64()?,
                title: str_at(pr, &["title"]).to_string(),
                url: str_at(pr, &["url"]).to_string(),
                mergeable: str_at(pr, &["mergeable"]) == "MERGEABLE",
                draft: pr.get("isDraft").and_then(Value::as_bool).unwrap_or(false),
                checks: rollup(pr.get("statusCheckRollup")),
            })
        })
        .collect()
}

fn rollup(rollup: Option<&Value>) -> Checks {
    let Some(items) = rollup.and_then(Value::as_array).filter(|a| !a.is_empty()) else {
        return Checks::None;
    };
    let mut pending = false;
    for item in items {
        // CheckRun: status + conclusion. StatusContext: state.
        let verdict = match str_at(item, &["conclusion"]) {
            "" => str_at(item, &["state"]),
            c => c,
        };
        match verdict {
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => {}
            "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED"
            | "STARTUP_FAILURE" => return Checks::Red,
            _ => pending = true,
        }
    }
    if pending {
        Checks::Pending
    } else {
        Checks::Green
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
        });
    }
    if lower > 0 {
        facts.push(Fact {
            key: format!("{WATCH_SECURITY_ALERTS}:lower"),
            watch: WATCH_SECURITY_ALERTS.to_string(),
            summary: format!("{lower} further open dependency alert(s) of lower severity"),
            detail: String::new(),
        });
    }
    facts
}

/// The newest run of each workflow on the default branch; failing ones
/// become facts. `gh run list` is newest-first.
pub fn parse_ci_runs(json: &Value, branch: &str) -> Vec<Fact> {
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
                key: format!("{WATCH_CI}:{workflow}"),
                watch: WATCH_CI.to_string(),
                summary: format!("workflow `{workflow}` is failing on `{branch}`"),
                detail: format!("at {sha}\n{}", str_at(run, &["url"])),
            });
        }
    }
    facts
}

pub fn parse_cargo_audit(json: &Value) -> Vec<Fact> {
    json.get("vulnerabilities")
        .and_then(|v| v.get("list"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_FACTS_PER_WATCH)
        .map(|vuln| {
            let id = str_at(vuln, &["advisory", "id"]);
            let package = str_at(vuln, &["package", "name"]);
            Fact {
                key: format!("{WATCH_AUDIT}:cargo:{id}:{package}"),
                watch: WATCH_AUDIT.to_string(),
                summary: format!(
                    "cargo audit: {id} in `{package}` {} — {}",
                    str_at(vuln, &["package", "version"]),
                    str_at(vuln, &["advisory", "title"])
                ),
                detail: str_at(vuln, &["advisory", "url"]).to_string(),
            }
        })
        .collect()
}

/// One fact when npm reports critical or high vulnerabilities.
pub fn parse_npm_audit(json: &Value) -> Vec<Fact> {
    let count = |level: &str| {
        json.get("metadata")
            .and_then(|m| m.get("vulnerabilities"))
            .and_then(|v| v.get(level))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let (critical, high) = (count("critical"), count("high"));
    if critical + high == 0 {
        return Vec::new();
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
    vec![Fact {
        key: format!("{WATCH_AUDIT}:npm"),
        watch: WATCH_AUDIT.to_string(),
        summary: format!("npm audit: {critical} critical and {high} high severity vulnerabilities"),
        detail: format!("affected: {}", packages.join(", ")),
    }]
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
    })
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
            issues.len(),
            if issues.len() == 1 { "" } else { "s" },
            issues[0].get("number").and_then(Value::as_u64).unwrap_or(0),
            str_at(&issues[0], &["title"])
        ),
        detail,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bump {
    Patch,
    Minor,
    Major,
}

/// Classify a Dependabot title ("Bump serde from 1.0.1 to 1.0.2"). Grouped
/// updates and anything unparsable return `None` and are never auto-merged.
fn bump_of(title: &str) -> Option<Bump> {
    let lower = title.to_ascii_lowercase();
    let from = lower.split(" from ").nth(1)?;
    let (old, rest) = from.split_once(" to ")?;
    let new = rest.split_whitespace().next()?;
    // A prerelease or build-tagged version (`2.0.0-rc.1`) is not a plain
    // bump: its three numbers say nothing about what changed.
    let parse = |v: &str| -> Option<Vec<u64>> {
        if v.contains(['-', '+']) {
            return None;
        }
        let parts: Vec<u64> = v
            .trim_start_matches('v')
            .split(['.', '-', '+'])
            .take(3)
            .map(|p| p.parse().ok())
            .collect::<Option<_>>()?;
        (parts.len() == 3).then_some(parts)
    };
    let (old, new) = (parse(old.trim())?, parse(new)?);
    Some(if old[0] != new[0] {
        Bump::Major
    } else if old[1] != new[1] {
        // In 0.x a minor bump may break, by semver's own rules.
        if old[0] == 0 {
            Bump::Major
        } else {
            Bump::Minor
        }
    } else {
        Bump::Patch
    })
}

/// Dependabot PRs Doppel may merge under `policy`: not a draft, mergeable,
/// every check green, and a version bump within the allowed range.
pub fn merge_candidates(prs: &[DependabotPr], policy: DependabotMerge) -> Vec<&DependabotPr> {
    prs.iter()
        .filter(|pr| !pr.draft && pr.mergeable && pr.checks == Checks::Green)
        .filter(|pr| {
            matches!(
                (policy, bump_of(&pr.title)),
                (DependabotMerge::Patch, Some(Bump::Patch))
                    | (DependabotMerge::Minor, Some(Bump::Patch | Bump::Minor))
            )
        })
        .collect()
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
            mergeable: true,
            draft: false,
            checks,
        }
    }

    #[test]
    fn fix_pull_requests_are_the_ones_on_doppel_branches() {
        let json = serde_json::json!([
            {"number": 412, "url": "u1", "state": "MERGED", "headRefName": "doppel/fix-lock-ab12cd",
             "statusCheckRollup": [{"conclusion": "SUCCESS"}]},
            {"number": 413, "url": "u2", "state": "OPEN", "headRefName": "doppel/retry-ef34ab",
             "statusCheckRollup": [{"conclusion": "FAILURE"}]},
            {"number": 9, "url": "u3", "state": "OPEN", "headRefName": "feat/other",
             "statusCheckRollup": []},
        ]);
        let prs = parse_fix_prs(&json);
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
    fn dependabot_prs_parse_checks_from_both_rollup_shapes() {
        let json = json!([
            { "number": 1, "title": "Bump a from 1.0.0 to 1.0.1", "url": "u1",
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
            { "title": "no number" }
        ]);
        let prs = parse_dependabot_prs(&json);
        assert_eq!(
            prs.iter()
                .map(|p| (p.number, p.checks, p.mergeable))
                .collect::<Vec<_>>(),
            vec![
                (1, Checks::Green, true),
                (2, Checks::Pending, false),
                (3, Checks::Red, true),
                (4, Checks::None, true),
            ]
        );
        let fact = dependabot_fact(&prs).unwrap();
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
            merge_candidates(&prs, policy)
                .iter()
                .map(|p| p.number)
                .collect()
        };
        assert!(numbers(DependabotMerge::Off).is_empty());
        assert_eq!(numbers(DependabotMerge::Patch), vec![1]);
        assert_eq!(numbers(DependabotMerge::Minor), vec![1, 2]);
    }

    #[test]
    fn bump_classification_handles_prefixes_and_zero_major() {
        assert_eq!(bump_of("Bump x from v2.1.0 to v2.1.5"), Some(Bump::Patch));
        assert_eq!(bump_of("Bump x from 2.0.0-beta.1 to 2.0.0-rc.1"), None);
        assert_eq!(bump_of("Bump x from 2.0.0 to 2.0.1-rc.1"), None);
        assert_eq!(
            bump_of("build(deps): bump x from 2.1.0 to 2.2.0 in /web"),
            Some(Bump::Minor)
        );
        assert_eq!(bump_of("Bump x from 0.3.9 to 0.4.0"), Some(Bump::Major));
        assert_eq!(bump_of("Bump x from 1.2 to 1.3"), None);
        assert_eq!(bump_of("Update lockfile"), None);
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
    }

    #[test]
    fn audits_parse_cargo_and_npm_reports() {
        let cargo = json!({ "vulnerabilities": { "count": 1, "list": [
            { "advisory": { "id": "RUSTSEC-2024-0001", "title": "Use after free",
                            "url": "https://rustsec.org/x" },
              "package": { "name": "foo", "version": "0.1.2" } } ] } });
        let facts = parse_cargo_audit(&cargo);
        assert_eq!(facts[0].key, "audit:cargo:RUSTSEC-2024-0001:foo");
        assert_eq!(
            facts[0].summary,
            "cargo audit: RUSTSEC-2024-0001 in `foo` 0.1.2 — Use after free"
        );
        assert!(parse_cargo_audit(&json!({ "vulnerabilities": { "list": [] } })).is_empty());

        let npm = json!({
            "metadata": { "vulnerabilities": { "critical": 1, "high": 2, "moderate": 5 } },
            "vulnerabilities": {
                "zlib": { "severity": "high" }, "axios": { "severity": "critical" },
                "minor-thing": { "severity": "moderate" } } });
        let facts = parse_npm_audit(&npm);
        assert_eq!(
            facts[0].summary,
            "npm audit: 1 critical and 2 high severity vulnerabilities"
        );
        assert_eq!(facts[0].detail, "affected: axios, zlib");
        let clean = json!({ "metadata": { "vulnerabilities": { "moderate": 3 } } });
        assert!(parse_npm_audit(&clean).is_empty());
    }
}
