//! tidy's sync, collection, reads and clicks (plan 60 §3.3,
//! `raum_core::doppel::duty::tidy`). After each beat the sync opens a pass
//! when one is due; when no session of the project is working, code
//! collects the findings in the background: git (merged branches, old
//! worktrees, the developer's own TODOs) and the dead-code tools the project
//! already has. Every tool runs as an argv with raum's session variables
//! removed, in its own process group, with no stdin, a read cap and a
//! timeout; no project script, no `npx`, no build. Before the judge's step,
//! [`material`] reads raum's excerpt of each finding.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use raum_core::config::TrackedSession;
use raum_core::doppel::duty::tidy::{
    self, ACTION_CLEANUP, ACTION_DELETE_BRANCHES, ACTION_SHOW_FINDINGS, Cadence, Collected,
    Finding, MergedBranch, STEP_COLLECT, TidyDetail, TidyMaterial, WorktreeFacts,
};
use raum_core::doppel::duty::work::Material;
use raum_core::doppel::duty::{Opened, Tell};
use raum_core::doppel::{
    DoppelOp, DoppelOps, Duty, DutyFilter, DutyKind, LedgerLimits, WATCH_TIDY,
};
use tauri::{AppHandle, Runtime};
use tracing::{debug, warn};

use super::super::dispatch::{FixOrigin, dispatch_fix};
use super::super::service::{DoppelService, manifest_dirs, now_ms};
use super::super::watch::{gh_json, run_bounded_raw_env};
use crate::commands::github::gh;

const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const TOOL_TIMEOUT: Duration = Duration::from_secs(180);
/// Bytes read from each of a finder's stdout and stderr.
const READ_CAP: usize = 1024 * 1024;

/// Projects whose findings are being collected now.
static COLLECTING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// The dead-code tools found on this machine for a project.
#[derive(Debug, Clone, Default)]
pub(super) struct Tools {
    pub machete: bool,
    pub vulture: Option<PathBuf>,
    pub staticcheck: Option<PathBuf>,
}

impl Tools {
    /// What is installed: `cargo-machete` and `staticcheck` on `PATH`,
    /// `vulture` in the project's `.venv` or on `PATH`.
    pub(super) fn find(root: &Path) -> Self {
        let venv = root.join(".venv/bin/vulture");
        Self {
            machete: which::which("cargo-machete").is_ok(),
            vulture: if venv.is_file() {
                Some(venv)
            } else {
                which::which("vulture").ok()
            },
            staticcheck: which::which("staticcheck").ok(),
        }
    }
}

/// When the project's next pass is due ([`tidy::tidy_due`]).
fn cadence(svc: &DoppelService, slug: &str, now: u64) -> Cadence {
    let ledger = svc.ledger(slug);
    let inventory = &ledger.situation.inventory;
    Cadence {
        ready: ledger.understanding.ready(),
        first_seen_ms: ledger.work.tidy_first_seen_ms,
        last_pass_ms: ledger.work.tidy_last_ms,
        last_work_ms: ledger
            .activity
            .last_turn_ms
            .max(inventory.newest_commit_ms)
            .max(inventory.newest_session_ms),
        deployed_or_committed: ledger.situation.operated(now)
            || ledger.files_say_deployed()
            || ledger.situation.counting(now).next().is_some(),
    }
}

/// Bring the project's tidy pass up to this beat: open the next when it is
/// due (settling one still waiting for the developer), and start collecting
/// when no session works in the project. `muted`: tidying is switched off.
/// `sessions`: the project's raum sessions; `working`: one of them works.
/// What the pass finds is told when collection ends.
pub(super) fn sync(
    svc: &DoppelService,
    slug: &str,
    root: &Path,
    muted: bool,
    sessions: &[TrackedSession],
    working: bool,
    now: u64,
) {
    let store = svc.store();
    let live: Vec<Duty> = store
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Tidy)
        .collect();
    if muted {
        for duty in &live {
            let _ = store.update_duty(slug, &duty.id, now, |d| {
                tidy::drop_muted(d);
                true
            });
        }
        return;
    }
    if svc.ledger(slug).work.tidy_first_seen_ms == 0 {
        svc.mutate(slug, |ledger, now| {
            ledger.work.tidy_first_seen_ms = now;
            true
        });
    }
    let collecting = live.iter().find(|d| d.step == STEP_COLLECT);
    let mut to_collect = collecting.map(|d| d.id.clone());
    if collecting.is_none() {
        if let Some(due) = tidy::tidy_due(&cadence(svc, slug, now), now).filter(|t| *t <= now) {
            for duty in &live {
                let _ = store.update_duty(slug, &duty.id, now, |d| {
                    tidy::replaced(d);
                    true
                });
            }
            if let Some(new) = tidy::opens(due, now) {
                let opened = store.open_duty(slug, new, now);
                if let Ok(Opened::New(_) | Opened::Existing(_)) = &opened {
                    // A pass is had once per due date, also one dropped.
                    svc.mutate(slug, |ledger, _| {
                        let changed = ledger.work.tidy_last_ms != due;
                        ledger.work.tidy_last_ms = due;
                        changed
                    });
                }
                match opened {
                    Ok(Opened::New(duty)) => to_collect = Some(duty.id),
                    Ok(Opened::Existing(_)) => {}
                    Ok(Opened::Refused(why)) => {
                        debug!(why, project = slug, "doppel: tidy pass not opened");
                    }
                    Err(e) => warn!(error = %e, project = slug, "doppel: tidy pass not opened"),
                }
            }
        }
    }
    if let Some(duty_id) = to_collect.filter(|_| !working)
        && COLLECTING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(slug.to_string())
    {
        let (svc, slug, root) = (svc.clone(), slug.to_string(), root.to_path_buf());
        let sessions = sessions.to_vec();
        tauri::async_runtime::spawn(async move {
            let tools = Tools::find(&root);
            let found = collect(&root, &tools, &sessions, now_ms()).await;
            if let Some(tell) = take_collected(&svc, &slug, &duty_id, found, now_ms()) {
                svc.post_tell(&slug, &tell);
            }
            COLLECTING
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&slug);
        });
    }
}

/// Write what was collected onto the pass ([`tidy::collected`]), leaving
/// out findings judged worth keeping and those an open cleanup card covers.
/// Returns the line the developer is told, if any.
pub(super) fn take_collected(
    svc: &DoppelService,
    slug: &str,
    duty_id: &str,
    found: Collected,
    now: u64,
) -> Option<Tell> {
    let ledger = svc.ledger(slug);
    let in_cards: BTreeSet<String> = ledger
        .items
        .iter()
        .filter(|i| i.status.is_live())
        .flat_map(|i| i.sources.iter())
        .filter_map(|s| s.strip_prefix("tidy:"))
        .map(str::to_string)
        .collect();
    let mut told = false;
    let mut found = Some(found);
    let written = svc.store().update_duty(slug, duty_id, now, |d| {
        let Some(found) = found
            .take()
            .filter(|_| d.step == STEP_COLLECT && d.state.is_live())
        else {
            return false;
        };
        told = tidy::collected(d, found, &ledger.work.tidy_kept, &in_cards, now);
        true
    });
    match written {
        Ok(Some(after)) if told => Some(tidy::tell(&after)),
        Ok(_) => None,
        Err(e) => {
            warn!(error = %e, project = slug, "doppel: tidy findings not saved");
            None
        }
    }
}

// ---- collecting ----------------------------------------------------------------

/// Run one finder: its exit code and output (stderr too when it failed),
/// `None` when it is not installed, did not finish or was cut at the cap.
async fn run(
    dir: &Path,
    argv: &[&str],
    env: &[(&str, &str)],
    timeout: Duration,
) -> Option<(Option<i32>, String)> {
    let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
    match run_bounded_raw_env(dir, &argv, env, timeout, READ_CAP).await {
        Ok((exit, text, false)) if exit.is_some() => Some((exit, text)),
        Ok(_) => {
            debug!(program = %argv[0], "doppel: a tidy finder did not finish");
            None
        }
        Err(e) => {
            debug!(error = %e, "doppel: a tidy finder is not installed");
            None
        }
    }
}

/// A `git` command's stdout when it succeeded.
async fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut argv = vec!["git"];
    argv.extend_from_slice(args);
    match run(dir, &argv, &[], GIT_TIMEOUT).await {
        Some((Some(0), out)) => Some(out),
        _ => None,
    }
}

/// The default branch: `origin/HEAD`, else `main` or `master` when it
/// exists.
async fn default_branch(root: &Path) -> Option<String> {
    if let Some(head) = git(
        root,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )
    .await
    {
        let name = head.trim().trim_start_matches("origin/").to_string();
        if tidy::branch_ok(&name) {
            return Some(name);
        }
    }
    for name in ["main", "master"] {
        let r = format!("refs/heads/{name}");
        if git(root, &["rev-parse", "--verify", "--quiet", &r])
            .await
            .is_some()
        {
            return Some(name.to_string());
        }
    }
    None
}

/// Everything a pass finds, by code alone. `sessions`: the project's raum
/// sessions (a branch or worktree one works on is never listed).
pub(super) async fn collect(
    root: &Path,
    tools: &Tools,
    sessions: &[TrackedSession],
    now: u64,
) -> Collected {
    let mut c = Collected::default();
    let (branches, worktrees, git_ok) = branches_and_worktrees(root, sessions, now).await;
    c.branches = branches;
    c.worktrees = worktrees;
    let mut findings: Vec<Finding> = Vec::new();

    // The developer's own TODOs.
    if git_ok {
        findings.extend(todos(root, now).await);
        c.checked.push("git".to_string());
    } else {
        c.not_checked.push("git (it could not be read)".to_string());
    }

    // Unused Rust dependencies.
    if root.join("Cargo.toml").is_file() {
        // The tool itself, not `cargo machete`: a project's cargo config
        // could alias that name to one of its own commands.
        let out = if tools.machete {
            run(
                root,
                &["cargo-machete", "--skip-target-dir"],
                &[],
                TOOL_TIMEOUT,
            )
            .await
        } else {
            None
        };
        match out {
            Some((Some(0 | 1), out)) => {
                findings.extend(tidy::parse_machete(&out));
                c.checked.push("cargo machete".to_string());
            }
            _ if tools.machete => c
                .not_checked
                .push("Rust (cargo machete failed)".to_string()),
            _ => c.not_checked.push("Rust (no cargo-machete)".to_string()),
        }
    }

    // Unused TypeScript code, with the project's own `tsc` only.
    let ts_dirs: Vec<(PathBuf, String)> = manifest_dirs(root)
        .into_iter()
        .filter(|(dir, _)| {
            dir.join("tsconfig.json").is_file() && dir.join("package.json").is_file()
        })
        .collect();
    let mut ts_ran = false;
    for (dir, rel) in &ts_dirs {
        let tsc = dir.join("node_modules/.bin/tsc");
        if !tsc.is_file() {
            continue;
        }
        let tsc = tsc.to_string_lossy().into_owned();
        let argv = [
            tsc.as_str(),
            "--noEmit",
            "--incremental",
            "false",
            "--noUnusedLocals",
            "--noUnusedParameters",
            "--pretty",
            "false",
            "-p",
            "tsconfig.json",
        ];
        if let Some((Some(_), out)) = run(dir, &argv, &[], TOOL_TIMEOUT).await {
            findings.extend(tidy::parse_tsc(&out, rel));
            ts_ran = true;
        }
    }
    if ts_ran {
        c.checked.push("tsc".to_string());
    } else if !ts_dirs.is_empty() {
        c.not_checked
            .push("TypeScript (no tsc in node_modules)".to_string());
    }

    // Unused Python code.
    if ["pyproject.toml", "setup.py", "requirements.txt"]
        .iter()
        .any(|f| root.join(f).is_file())
    {
        let out = match &tools.vulture {
            Some(vulture) => {
                let vulture = vulture.to_string_lossy().into_owned();
                let argv = [
                    vulture.as_str(),
                    ".",
                    "--min-confidence",
                    "80",
                    "--exclude",
                    ".venv,venv,node_modules,build,dist",
                ];
                run(root, &argv, &[], TOOL_TIMEOUT).await
            }
            None => None,
        };
        match out {
            // vulture exits 3 when it found dead code.
            Some((Some(0 | 3), out)) => {
                findings.extend(tidy::parse_vulture(&out));
                c.checked.push("vulture".to_string());
            }
            _ if tools.vulture.is_some() => {
                c.not_checked.push("Python (vulture failed)".to_string());
            }
            _ => c.not_checked.push("Python (no vulture)".to_string()),
        }
    }

    // Unused Go code; the module is never changed and nothing is fetched.
    if root.join("go.mod").is_file() {
        let out = match &tools.staticcheck {
            Some(sc) => {
                let sc = sc.to_string_lossy().into_owned();
                let argv = [sc.as_str(), "-checks", "U1000", "-f", "text", "./..."];
                let env = [("GOFLAGS", "-mod=readonly"), ("GOPROXY", "off")];
                run(root, &argv, &env, TOOL_TIMEOUT).await
            }
            None => None,
        };
        match out {
            Some((Some(0 | 1), out)) => {
                findings.extend(tidy::parse_staticcheck(&out));
                c.checked.push("staticcheck".to_string());
            }
            _ if tools.staticcheck.is_some() => {
                c.not_checked.push("Go (staticcheck failed)".to_string());
            }
            _ => c.not_checked.push("Go (no staticcheck)".to_string()),
        }
    }
    c.findings = findings;
    c
}

/// Merged branches and old worktrees; whether git could be read.
async fn branches_and_worktrees(
    root: &Path,
    sessions: &[TrackedSession],
    now: u64,
) -> (Vec<MergedBranch>, Vec<tidy::OldWorktree>, bool) {
    let Some(listed) = git(root, &["worktree", "list", "--porcelain"]).await else {
        return (Vec::new(), Vec::new(), false);
    };
    let rows = tidy::parse_worktrees(&listed);
    let refs = tidy::parse_refs(
        &git(
            root,
            &[
                "for-each-ref",
                "refs/heads",
                "--format=%(refname:short) %(objectname) %(committerdate:unix)",
            ],
        )
        .await
        .unwrap_or_default(),
    );
    let default = default_branch(root).await;
    let merged_by_git: Vec<String> = match &default {
        Some(d) => git(
            root,
            &["branch", "--merged", d, "--format=%(refname:short)"],
        )
        .await
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect(),
        None => Vec::new(),
    };
    let prs = gh_json(
        gh::run(
            root,
            &[
                "pr",
                "list",
                "--state",
                "merged",
                "--limit",
                "100",
                "--json",
                "headRefName,headRefOid,number,mergedAt",
            ],
        )
        .await,
    )
    .map(|j| tidy::parse_merged_prs(&j))
    .unwrap_or_default();
    // A branch checked out anywhere, or in a worktree a session uses.
    let session_paths: BTreeSet<String> = sessions
        .iter()
        .map(|s| s.worktree_id.clone().unwrap_or_default())
        .map(|p| {
            if p.is_empty() {
                root.to_string_lossy().into_owned()
            } else {
                p
            }
        })
        .collect();
    let busy: BTreeSet<String> = rows.iter().filter_map(|r| r.branch.clone()).collect();
    let branches = default.as_deref().map_or_else(Vec::new, |d| {
        tidy::merged_branches(&refs, &merged_by_git, &prs, d, &busy)
    });
    let squashed: BTreeSet<&str> = prs
        .iter()
        .filter(|p| {
            refs.iter()
                .any(|r| r.name == p.head_ref && r.oid == p.head_oid)
        })
        .map(|p| p.head_ref.as_str())
        .collect();
    let mut facts: Vec<WorktreeFacts> = Vec::new();
    for row in rows.iter().skip(1) {
        let path = Path::new(&row.path);
        let (clean, last_commit_ms) = if row.prunable {
            (true, 0)
        } else {
            let status = git(path, &["status", "--porcelain"]).await;
            let last = git(path, &["log", "-1", "--format=%ct"])
                .await
                .and_then(|t| t.trim().parse::<u64>().ok())
                .unwrap_or(0);
            (status.is_some_and(|s| s.trim().is_empty()), last * 1000)
        };
        let merged_or_gone = row.branch.as_deref().is_some_and(|b| {
            merged_by_git.iter().any(|m| m == b)
                || squashed.contains(b)
                || !refs.iter().any(|r| r.name == b)
        });
        facts.push(WorktreeFacts {
            row: row.clone(),
            clean,
            merged_or_gone,
            session_recent: session_paths.contains(&row.path),
            last_commit_ms,
        });
    }
    (branches, tidy::old_worktrees(&facts, now), true)
}

/// The developer's own TODOs, 30 to 180 days old.
async fn todos(root: &Path, now: u64) -> Vec<Finding> {
    let Some(email) = git(root, &["config", "user.email"]).await else {
        return Vec::new();
    };
    let grep = git(
        root,
        &[
            "grep",
            "-n",
            "-I",
            "-w",
            "-e",
            "TODO",
            "-e",
            "FIXME",
            "-e",
            "XXX",
            "-e",
            "HACK",
            "--",
            ".",
            ":!*.lock",
            ":!vendor",
            ":!node_modules",
            ":!third_party",
        ],
    )
    .await
    .unwrap_or_default();
    let hits = tidy::parse_grep(&grep);
    let mut blames: BTreeMap<String, BTreeMap<usize, (String, u64)>> = BTreeMap::new();
    let files: BTreeSet<&str> = hits.iter().map(|h| h.path.as_str()).collect();
    for path in files {
        if let Some(porcelain) = git(root, &["blame", "--line-porcelain", "--", path]).await {
            blames.insert(path.to_string(), tidy::parse_blame(&porcelain));
        }
    }
    tidy::todo_findings(&hits, &blames, &email, now)
}

// ---- before the judge ------------------------------------------------------------

/// What the judge is shown: raum's excerpt of each finding (credential
/// files never read), and which findings fit its prompt.
pub(super) fn material(root: &Path, duty: &Duty) -> Material {
    let detail = TidyDetail::of(duty);
    let mut excerpts: BTreeMap<String, String> = BTreeMap::new();
    for f in &detail.findings {
        if let Some(text) = super::respond::read_file(root, &f.path)
            && let Some(e) = tidy::excerpt(&text, f.line, &f.symbol)
        {
            excerpts.insert(f.id.clone(), e);
        }
    }
    let ids = tidy::listed(&detail, &excerpts);
    Material::Tidy(Box::new(TidyMaterial { excerpts, ids }))
}

/// After the judge answered: what it said to keep is not judged again.
pub(super) fn after_answer(svc: &DoppelService, slug: &str, duty: &Duty) {
    let kept = tidy::kept_ids(duty);
    if kept.is_empty() {
        return;
    }
    svc.mutate(slug, |ledger, now| {
        tidy::remember_kept(&mut ledger.work.tidy_kept, &kept, now)
    });
}

// ---- the developer's clicks ----------------------------------------------------

/// A click on one of a tidy pass's own ⋯ entries. Returns the sentence the
/// hint line shows (for Show findings, the list).
pub(super) async fn act<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    slug: &str,
    duty: &Duty,
    action: &str,
    arg: Option<&str>,
) -> Result<String, String> {
    match action {
        ACTION_SHOW_FINDINGS => Ok(tidy::findings_text(duty)),
        ACTION_CLEANUP => {
            let index = arg
                .and_then(|a| a.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let item = cleanup_card(svc, slug, duty, index)?;
            dispatch_fix(app, slug, &item, FixOrigin::User).await?;
            Ok("Started a cleanup in a worktree.".to_string())
        }
        ACTION_DELETE_BRANCHES => {
            let root = super::maintain::root_of(app, slug).ok_or("doppel no longer has that.")?;
            let detail = TidyDetail::of(duty);
            let (deleted, refused) = delete_branches(&root, &detail.branches).await;
            let gone: BTreeSet<&str> = deleted.iter().map(String::as_str).collect();
            let _ = svc.store().update_duty(slug, &duty.id, now_ms(), |d| {
                let mut detail = TidyDetail::of(d);
                detail.branches.retain(|b| !gone.contains(b.name.as_str()));
                d.detail = serde_json::to_value(&detail).unwrap_or_default();
                !gone.is_empty()
            });
            Ok(deleted_line(&deleted, &refused))
        }
        _ => Err(duty.settle_refusal().to_string()),
    }
}

/// "Deleted 3 branches. Kept feature/x: it moved since it was merged."
pub(super) fn deleted_line(deleted: &[String], refused: &[(String, String)]) -> String {
    let mut out = match deleted.len() {
        0 => "Deleted no branch.".to_string(),
        1 => format!("Deleted {}.", deleted[0]),
        n => format!("Deleted {n} branches."),
    };
    for (name, why) in refused {
        let _ = write!(out, " Kept {name}: {why}.");
    }
    out
}

/// Delete the merged branches a pass listed, checked again now: a branch
/// checked out in a worktree, or whose tip moved since it was found, is
/// kept. A branch git merged is deleted with `git branch -d` (git itself
/// refuses an unmerged one); a squash-merged one with `-D`, only while its
/// tip is still the merged pull request's head.
pub(super) async fn delete_branches(
    root: &Path,
    branches: &[MergedBranch],
) -> (Vec<String>, Vec<(String, String)>) {
    let checked_out: BTreeSet<String> = git(root, &["worktree", "list", "--porcelain"])
        .await
        .map(|out| {
            tidy::parse_worktrees(&out)
                .into_iter()
                .filter_map(|r| r.branch)
                .collect()
        })
        .unwrap_or_default();
    let mut deleted = Vec::new();
    let mut refused = Vec::new();
    for b in branches {
        if !tidy::branch_ok(&b.name) {
            refused.push((
                b.name.clone(),
                "its name is not one raum passes to git".into(),
            ));
            continue;
        }
        if checked_out.contains(&b.name) {
            refused.push((b.name.clone(), "it is checked out".into()));
            continue;
        }
        let r = format!("refs/heads/{}", b.name);
        let Some(tip) = git(root, &["rev-parse", "--verify", "--quiet", &r]).await else {
            // Already gone.
            continue;
        };
        if tip.trim() != b.tip {
            refused.push((b.name.clone(), "it moved since it was merged".into()));
            continue;
        }
        let flag = if b.pr.is_some() { "-D" } else { "-d" };
        if git(root, &["branch", flag, &b.name]).await.is_some() {
            deleted.push(b.name.clone());
        } else {
            refused.push((b.name.clone(), "git would not delete it".into()));
        }
    }
    (deleted, refused)
}

/// The card for proposal `index`: the one the pass already led to, else a
/// new one. Its prompt lists only what was judged `remove`.
fn cleanup_card(
    svc: &DoppelService,
    slug: &str,
    duty: &Duty,
    index: usize,
) -> Result<String, String> {
    let card = tidy::cleanup_card(duty, index).ok_or("That cleanup is no longer offered.")?;
    let ledger = svc.ledger(slug);
    if let Some(item) = ledger
        .items
        .iter()
        .find(|i| i.status.is_live() && i.sources.first() == card.sources.first())
    {
        return Ok(item.id.clone());
    }
    let op = DoppelOp {
        op: "add".to_string(),
        title: Some(card.title),
        why: Some(card.why),
        kind: Some("next".to_string()),
        evidence: Some(card.evidence),
        prompt: Some(card.prompt),
        watch: Some(WATCH_TIDY.to_string()),
        sources: Some(card.sources),
        ..DoppelOp::default()
    };
    let mut added = None;
    svc.mutate(slug, |ledger, now| {
        let limits = LedgerLimits {
            // The developer asked for it.
            max_open: usize::MAX,
            ..LedgerLimits::default()
        };
        let ops = DoppelOps {
            ops: vec![op],
            ..DoppelOps::default()
        };
        added = ledger
            .apply_ops(&ops, limits, now)
            .added_ids
            .first()
            .cloned();
        added.is_some()
    });
    added.ok_or_else(|| "doppel could not make a card for this.".to_string())
}

#[cfg(test)]
#[path = "tidy_tests.rs"]
mod tests;
