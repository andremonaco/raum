//! maintain's sync, reads and clicks (plan 60 §3.2): after each beat, the
//! Dependabot pull requests and alerts the watches listed decide which
//! updates doppel follows and where each stands
//! (`raum_core::doppel::duty::maintain`); a pull request or alert that left
//! its list is read once by number. Code only, free. Before a step,
//! [`material`] counts the failing checks' logs with raum's reducer and
//! finds where the project uses the package; after a `fix` answer,
//! [`after_fix_answer`] makes the card and starts the fix only where fixes
//! may start on their own. What code decides alone (ready to merge, only
//! conflicting, alerts one fix can update) is one duty with one line
//! (`maintain::batch`), and [`auto_fix_batch`] starts its fix where fixes
//! may start on their own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use raum_core::config::{DependabotMerge, DoppelConfig};
use raum_core::doppel::duty::maintain::{
    self, ACTION_CHOOSE, ACTION_HOLD, AlertRow, Checks, ClosedPr, MaintainDetail, Seen,
    UpdateMaterial, UpdatePr, batch,
};
use raum_core::doppel::duty::work::{self, Material};
use raum_core::doppel::headless::SCRUBBED_ENV;
use raum_core::doppel::logs::{self, LogDigest, LogFormat};
use raum_core::doppel::{
    Duty, DutyFilter, DutyKind, WATCH_DEPENDABOT_PRS, WATCH_SECURITY_ALERTS, is_secret_path,
    redact_text,
};
use serde_json::Value;
use tauri::{AppHandle, Manager, Runtime};
use tracing::{debug, warn};

use super::super::dispatch::{auto_fix_refusal, isolated_worker_installed};
use super::super::service::{DoppelService, file_lines, now_ms, usage_excerpts};
use super::super::watch::{
    DependabotPr, WatchReport, can_auto_merge, failing_checks, gh_json, run_bounded_raw,
};
use super::work::StepEnv;
use crate::commands::github::gh;
use crate::state::AppHandleState;

/// How long one failed run's log may take to read.
const LOG_TIMEOUT: Duration = Duration::from_secs(60);
/// What a fix prompt says when the default branch is unknown.
const DEFAULT_BRANCH: &str = "the default branch";

fn ran(report: &WatchReport, watch: &str) -> bool {
    report.collected.iter().any(|w| w == watch) || report.judged.iter().any(|(w, _)| w == watch)
}

/// The followed pull request after it left the open list.
async fn closed_pr(root: &Path, number: u64) -> Option<ClosedPr> {
    let n = number.to_string();
    let json = gh_json(gh::run(root, &["pr", "view", &n, "--json", "state"]).await).ok()?;
    match json.get("state").and_then(Value::as_str)? {
        "MERGED" => Some(ClosedPr {
            number,
            merged: true,
        }),
        "CLOSED" => Some(ClosedPr {
            number,
            merged: false,
        }),
        _ => None,
    }
}

/// One alert by number, whatever its state.
async fn read_alert(root: &Path, number: u64) -> Option<AlertRow> {
    let path = format!("repos/{{owner}}/{{repo}}/dependabot/alerts/{number}");
    maintain::parse_alert(&gh_json(gh::run(root, &["api", &path]).await).ok()?)
}

/// What the developer set that maintain's sync keeps to.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Switches {
    /// The Dependabot pull request watch is switched off.
    pub muted_prs: bool,
    /// The security alert watch is switched off.
    pub muted_alerts: bool,
    /// What raum merges itself, which the developer is not asked to merge.
    pub merges: DependabotMerge,
}

/// Bring the project's maintain duties up to this beat.
///
/// Nothing is said here: every duty is opened, moved and folded into the
/// project's batch (`maintain::batch`) without a word, and speaks with the
/// message its step writes (`work::apply_answer`).
pub(super) async fn sync(
    svc: &DoppelService,
    slug: &str,
    root: &Path,
    switches: Switches,
    report: &WatchReport,
    now: u64,
) {
    let Switches {
        muted_prs,
        muted_alerts,
        merges,
    } = switches;
    let store = svc.store();
    let live: Vec<Duty> = store
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Maintain)
        .collect();
    let saved = |written: Result<Option<Duty>, raum_core::store::StoreError>| match written {
        Ok(after) => after,
        Err(e) => {
            warn!(error = %e, project = slug, "doppel: update duty not saved");
            None
        }
    };
    if muted_prs && muted_alerts {
        for duty in &live {
            saved(store.update_duty(slug, &duty.id, now, |d| {
                work::drop_muted(d);
                true
            }));
        }
        return;
    }
    let prs_ran = !muted_prs && ran(report, WATCH_DEPENDABOT_PRS);
    let alerts_ran =
        !muted_alerts && (ran(report, WATCH_SECURITY_ALERTS) || !report.alerts.is_empty());
    if !prs_ran && !alerts_ran {
        return;
    }
    // The batch is made from both lists: it moves only on a beat that read
    // every list that is not switched off.
    let both = (muted_prs || prs_ran) && (muted_alerts || alerts_ran);
    let mut prs: Vec<UpdatePr> = if prs_ran {
        report.dependabot.iter().map(DependabotPr::update).collect()
    } else {
        Vec::new()
    };
    prs.sort_by_key(|p| std::cmp::Reverse(p.number));
    let newest = |subject: &str| prs.iter().find(|p| p.subject() == subject);
    let open_alert = |subject: &str| {
        report
            .alerts
            .iter()
            .filter(|_| alerts_ran)
            .find(|a| a.state == "open" && a.severe() && a.subject() == subject)
    };
    for duty in live.iter().filter(|d| !batch::is_batch(d)) {
        let d = MaintainDetail::of(duty);
        let closed = match d.pr {
            Some(n) if prs_ran && !prs.iter().any(|p| p.number == n) => closed_pr(root, n).await,
            _ => None,
        };
        let alert = match d.alert {
            Some(n) if alerts_ran => match report.alerts.iter().find(|a| a.number == n) {
                Some(a) => Some(a.clone()),
                None => read_alert(root, n).await,
            },
            Some(_) => None,
            None => open_alert(&duty.subject).cloned(),
        };
        let seen = Seen {
            pr: newest(&duty.subject),
            closed,
            alert: alert.as_ref(),
        };
        saved(store.update_duty(slug, &duty.id, now, |d| {
            maintain::advance(d, &seen, now);
            // What code can decide alone is the batch's from here on.
            if both && maintain::belongs_to_batch(d, seen.pr, now) {
                work::drop(d, maintain::FOLDED);
            }
            true
        }));
    }
    // What is not followed yet and needs a model's help: one duty per
    // package, with the alert its pull request fixes.
    let own = || -> Vec<String> {
        store
            .duties(slug, DutyFilter::Live)
            .into_iter()
            .filter(|d| d.kind == DutyKind::Maintain && !batch::is_batch(d))
            .map(|d| d.subject)
            .collect()
    };
    // doppel just asked these for a rebase or a re-run: their listed state
    // is from before, so they wait for the next beat's.
    let asked: Vec<String> = prs
        .iter()
        .filter(|pr| report.asked.contains(&pr.number))
        .map(UpdatePr::subject)
        .collect();
    let mut followed = own();
    followed.extend(asked.iter().cloned());
    for pr in &prs {
        let subject = pr.subject();
        if followed.contains(&subject) {
            continue;
        }
        let Some(mut new) = maintain::opens_pr(pr, now) else {
            continue;
        };
        if let Some(with_alert) =
            open_alert(&subject).and_then(|alert| maintain::opens_alert(alert, Some(pr), now))
        {
            new = with_alert;
        }
        followed.push(subject);
        if let Err(e) = store.open_duty(slug, new, now) {
            warn!(error = %e, project = slug, "doppel: update duty not opened");
        }
    }
    if !both {
        return;
    }
    // The routine rest: one duty, one line.
    let followed = own();
    let by_raum: Vec<u64> = report
        .dependabot
        .iter()
        .filter(|pr| can_auto_merge(pr, merges))
        .map(|pr| pr.number)
        .collect();
    let alerts: &[AlertRow] = if alerts_ran { &report.alerts } else { &[] };
    let members = batch::collect(
        &prs,
        alerts,
        |subject| followed.iter().chain(&asked).any(|s| s == subject),
        |pr| by_raum.contains(&pr.number),
        now,
    );
    // It says nothing here: when the developer has something to do, the
    // duty asks for the step that writes its message (`batch::job`).
    match live.iter().find(|d| batch::is_batch(d)) {
        Some(duty) => {
            saved(store.update_duty(slug, &duty.id, now, |d| {
                batch::advance(d, members.clone(), now);
                true
            }));
        }
        None => {
            if let Some(new) = batch::opens(members, now)
                && let Err(e) = store.open_duty(slug, new, now)
            {
                warn!(error = %e, project = slug, "doppel: updates not opened");
            }
        }
    }
}

/// The project's routine updates have alerts one fix can update, and fixes
/// may start on their own here: make the card and start it, through the
/// same gates as any fix doppel starts (`auto_fix_refusal`,
/// `may_auto_fix`). Where fixes wait for a click, nothing is made: the
/// line's own Fix makes the card then.
pub(super) fn auto_fix_batch<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: &str,
    cfg: &DoppelConfig,
    default_branch: &str,
    backing_off: bool,
) {
    if cfg.fix_for(raum_core::config::WorkStage::Maintain) != raum_core::config::Autonomy::Auto
        || !svc.ledger(slug).understanding.ready()
    {
        return;
    }
    let Some(duty) = svc
        .store()
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .find(batch::wants_fix)
    else {
        return;
    };
    let id = match super::work::card_item(svc, slug, &duty, default_branch, 0) {
        Ok(id) => id,
        Err(why) => {
            debug!(
                project = slug,
                why, "doppel: no card for the routine updates"
            );
            return;
        }
    };
    let ledger = svc.ledger(slug);
    let isolatable = isolated_worker_installed();
    match auto_fix_refusal(cfg, &ledger, &id, isolatable, backing_off, now_ms()) {
        None if svc.may_auto_fix(slug, &id) => {
            super::super::dispatch::spawn_auto_fix(app, slug, &id);
        }
        why => debug!(project = slug, item = %id, ?why, "doppel: the updates' fix waits"),
    }
}

// ---- before a step -----------------------------------------------------------

/// What a maintain step is shown: one line per failed run, counted by
/// raum's reducer (never a log line), and where the project uses the
/// package.
pub(super) async fn material(root: &Path, duty: &Duty) -> Result<Material, String> {
    if batch::is_batch(duty) {
        return Ok(Material::Batch);
    }
    let d = MaintainDetail::of(duty);
    let mut signatures: Vec<String> = Vec::new();
    if let Some(n) = d.pr.filter(|_| d.checks == Checks::Red) {
        let n = n.to_string();
        let json =
            gh_json(gh::run(root, &["pr", "view", &n, "--json", "statusCheckRollup"]).await)?;
        // Checks of one run share its log: one line per run.
        let mut runs: BTreeMap<Option<u64>, Vec<String>> = BTreeMap::new();
        for check in failing_checks(json.get("statusCheckRollup")) {
            runs.entry(check.run_id).or_default().push(check.name);
        }
        let mut read = 0;
        for (run, names) in runs {
            let digest = match run {
                Some(id) if read < maintain::RUNS_READ => {
                    read += 1;
                    read_run(root, id).await
                }
                _ => None,
            };
            signatures.push(maintain::signature_line(&names.join(", "), digest.as_ref()));
        }
    }
    let usage = if d.package.is_empty() {
        Vec::new()
    } else {
        let (root, needle) = (root.to_path_buf(), d.package.clone());
        tokio::task::spawn_blocking(move || usage_excerpts(&root, &[needle]))
            .await
            .unwrap_or_default()
            .lines()
            .take(maintain::MAX_USAGE_LINES)
            .map(redact_text)
            .collect()
    };
    Ok(Material::Update(Box::new(UpdateMaterial {
        signatures,
        usage,
        default_branch: default_branch(root).await,
        ..UpdateMaterial::default()
    })))
}

/// One failed run's log (`gh run view <id> --log-failed`, at most
/// [`maintain::LOG_CAP`]), reduced to counts, classes and project places.
async fn read_run(root: &Path, id: u64) -> Option<LogDigest> {
    let argv: Vec<String> = ["gh", "run", "view", &id.to_string(), "--log-failed"]
        .iter()
        .map(ToString::to_string)
        .collect();
    let (exit, text, cut) = run_bounded_raw(root, &argv, LOG_TIMEOUT, maintain::LOG_CAP)
        .await
        .ok()?;
    if exit != Some(0) && !cut {
        debug!(run = id, "doppel: failed run's log not read");
        return None;
    }
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        logs::reduce(
            LogFormat::GithubActions,
            &text,
            0,
            u64::MAX,
            |class| class_known(&root, class),
            |path, line| in_repo(&root, path, line),
        )
    })
    .await
    .ok()
}

/// Whether the project's tracked files name `class` as a word.
pub(super) fn class_known(root: &Path, class: &str) -> bool {
    let mut cmd = std::process::Command::new("git");
    cmd.args(["grep", "-q", "-I", "-F", "-w", "-e", class, "--"])
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    for key in SCRUBBED_ENV {
        cmd.env_remove(key);
    }
    cmd.status().is_ok_and(|s| s.success())
}

/// The project's `path:line` for a path as a log wrote it (often absolute,
/// from the runner's checkout): the longest suffix of it that is a file of
/// the project, not a credential file, with that many lines.
pub(super) fn in_repo(root: &Path, path: &str, line: usize) -> Option<String> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    (0..parts.len()).find_map(|start| {
        let candidate = parts[start..].join("/");
        if is_secret_path(Path::new(&candidate)) {
            return None;
        }
        file_lines(root, &candidate)
            .filter(|n| line > 0 && line <= *n)
            .map(|_| format!("{candidate}:{line}"))
    })
}

/// The repository's default branch on GitHub, or words for it.
async fn default_branch(root: &Path) -> String {
    super::default_branch(root)
        .await
        .filter(|b| maintain::package_ok(b))
        .unwrap_or_else(|| DEFAULT_BRANCH.to_string())
}

// ---- after the step -----------------------------------------------------------

/// The step asked for a fix: make its card, and start the fix where fixes
/// may start on their own (`auto_fix_refusal`, `may_auto_fix`). The step's
/// input was code-made, so the card is not outside input.
pub(super) fn after_fix_answer<E: StepEnv>(
    svc: &DoppelService,
    env: &E,
    slug: &str,
    duty: &Duty,
    material: &Material,
    cfg: &DoppelConfig,
    backing_off: bool,
) {
    let default = match material {
        Material::Update(m) if !m.default_branch.is_empty() => m.default_branch.clone(),
        _ => DEFAULT_BRANCH.to_string(),
    };
    let id = match super::work::card_item(svc, slug, duty, &default, 0) {
        Ok(id) => id,
        Err(why) => {
            debug!(project = slug, why, "doppel: no card for an update's fix");
            return;
        }
    };
    let ledger = svc.ledger(slug);
    let isolatable = isolated_worker_installed();
    match auto_fix_refusal(cfg, &ledger, &id, isolatable, backing_off, now_ms()) {
        None if svc.may_auto_fix(slug, &id) => env.auto_fix(slug, &id),
        why => {
            debug!(project = slug, item = %id, ?why, "doppel: the update's fix waits for a click");
        }
    }
    // No place in the project code could confirm: one investigation of its
    // own per head, with the web unless `research_web` is off (plan 60
    // P6.3, plan 70 A7 as revised on 2026-12-07), once the
    // project's first overview was shown. The duty remembers the head
    // first, so a second step on the same head starts none.
    if ledger.understanding.ready()
        && maintain::wants_investigation(
            duty,
            cfg.research_for(raum_core::config::WorkStage::Maintain),
        )
    {
        let marked = svc
            .store()
            .update_duty(slug, &duty.id, now_ms(), maintain::mark_investigated);
        if matches!(marked, Ok(Some(_))) {
            env.auto_research(slug, &id);
        }
    }
}

// ---- the developer's clicks ----------------------------------------------------

pub(super) fn root_of<R: Runtime>(app: &AppHandle<R>, slug: &str) -> Option<PathBuf> {
    let state = app.state::<AppHandleState>();
    let store = state.config_store.lock().ok()?;
    store.read_project(slug).ok().flatten().map(|p| p.root_path)
}

/// The project's default branch on GitHub, or words for it: what an
/// update's fix opens its pull request against.
pub(super) async fn default_branch_of<R: Runtime>(app: &AppHandle<R>, slug: &str) -> String {
    match root_of(app, slug) {
        Some(root) => default_branch(&root).await,
        None => DEFAULT_BRANCH.to_string(),
    }
}

/// A click on one of a maintain duty's own ⋯ entries other than
/// Investigate and Fix (`work::act`). Returns the sentence the hint line
/// shows.
pub(super) fn act(
    svc: &DoppelService,
    slug: &str,
    duty: &Duty,
    action: &str,
    arg: Option<&str>,
) -> Result<String, String> {
    match action {
        ACTION_CHOOSE => {
            let package = arg.map(str::trim).unwrap_or_default();
            let mut left_out = None;
            svc.store()
                .update_duty(slug, &duty.id, now_ms(), |d| {
                    left_out = batch::choose(d, package);
                    left_out.is_some()
                })
                .map_err(|e| e.to_string())?;
            match left_out {
                Some(true) => Ok(format!("Left out {package}: no fix updates it.")),
                Some(false) => Ok(format!("{package} is part of the fix again.")),
                None => Err("That package is not among the updates.".to_string()),
            }
        }
        ACTION_HOLD => {
            svc.store()
                .update_duty(slug, &duty.id, now_ms(), |d| {
                    maintain::hold(d);
                    true
                })
                .map_err(|e| e.to_string())?;
            Ok("On hold. doppel brings it up again when the update changes.".to_string())
        }
        _ => Err(duty.settle_refusal().to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_paths_are_matched_to_project_files_by_their_longest_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/config.rs"), "a\nb\nc\n").unwrap();
        std::fs::write(root.join("config.rs"), "a\nb\nc\n").unwrap();
        std::fs::write(root.join(".env"), "A=1\nB=2\n").unwrap();
        assert_eq!(
            in_repo(root, "/home/runner/work/app/app/src/config.rs", 3).as_deref(),
            Some("src/config.rs:3")
        );
        assert_eq!(in_repo(root, "src/config.rs", 4), None);
        assert_eq!(in_repo(root, "/home/runner/work/app/app/.env", 1), None);
        assert_eq!(in_repo(root, "/etc/hosts", 1), None);
    }
}
