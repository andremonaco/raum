//! Delegated outcomes in the app (enable-proactive-doppel, tasks 5.1–5.6).
//! What a result needs, what was seen and who acts next is decided by code
//! alone in `raum_core::doppel::outcome`; this module reads what that looks
//! at (`gh`, `git`, the project's sessions), writes through
//! `DoppelStore::update_outcome`, starts a prepared correction the way an
//! automatic fix starts (`dispatch`: a worktree of doppel's own and a
//! session of an agent that cannot push, the credentials out of its
//! environment), and posts what an outcome owes the owner.
//!
//! * Accepting: [`accept_in`], from the chat turn, on the owner's own order or
//!   their click on proposed terms. Written once (`accept_outcome`), its
//!   receipt made by code, its first read started at once.
//! * Reconciling: [`after_beat`] reads the outcomes due after each
//!   heartbeat, [`reconcile_soon`] one outcome after it was accepted or
//!   the owner acted on it. A read is applied to the record as it stands
//!   when written; one that changed meanwhile is read again.
//! * Preparing: the picker ranks [`candidates`], asks [`check`] (every limit
//!   of `prepare_gate`) and calls [`start`]. The preparation is reserved in
//!   the record before anything is made, so a restart or a second beat
//!   never starts it twice, and decided again right before its session.
//! * The job: [`doppel_outcomes`] and [`doppel_outcome_control`].
//!
//! Nothing here pushes, tags, merges, publishes or deploys: a correction
//! stays on doppel's own branch in its worktree, and the release is the
//! owner's to merge.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::PoisonError;
use std::time::Duration;

use super::delegation::{self, Claim, Claimed};
use raum_core::agent::AgentState;
use raum_core::config::{Autonomy, DoppelConfig, TrackedSession, WorkStage};
use raum_core::doppel::duty::Budget;
use raum_core::doppel::harness::{HeadlessHarness, fix_harness};
use raum_core::doppel::outcome::{
    self as rules, Authority, ChangelogRead, Choice, CiRead, Control, Controlled, DelegationTerms,
    FilesRead, NewOutcome, Observation, Outcome, OutcomeSource, OutcomeState, OutcomeTell,
    OutcomeView, PrState, PrepareContext, PrepareGate, PrepareTarget, PreparedCorrection,
    PreparedRead, PreparedState, Read, ReleaseCandidate, ReleaseProcess,
};
use raum_core::doppel::policy::{Action, Subject, Verdict};
use raum_core::doppel::select::Candidate;
use raum_core::doppel::store::delegation::{
    Attempt, AttemptAction, AttemptKey, AttemptState, Evidence, Grant, Overlap, ReserveRequest,
    SourceKind, SourceRef,
};
use raum_core::doppel::store::outcome::{Accepted, OutcomeFilter, Updated};
use raum_core::doppel::{DoppelStore, ItemStatus, Ledger, ThreadMessage, ThreadRole};
use raum_core::harness::ModelOverride;
use tauri::{AppHandle, Manager, Runtime, State};
use tracing::{info, warn};

use super::dispatch::{discard_worktree, draft_flags, isolated_worker_installed, worker_worktree};
use super::duties::work::{ProjectBudget, StepCheck};
use super::service::{DoppelService, now_ms, project_session_working, resolve_strong_harness};
use super::watch::{gh_json, local_utc_offset};
use crate::commands::github::gh;
use crate::state::AppHandleState;

#[cfg(test)]
#[path = "outcome_tests.rs"]
mod tests;

/// What `gh pr list`/`gh pr view` is asked for (`rules::parse_candidate`).
const PR_FIELDS: &str = "number,url,title,headRefName,headRefOid,baseRefName,state,isDraft,isCrossRepository,mergeCommit";
/// A file's content at a commit, as it is.
const RAW: &str = "Accept: application/vnd.github.raw+json";
/// Workflow files read for the release process, at most, and their size.
const MAX_WORKFLOWS: usize = 50;
const MAX_WORKFLOW_BYTES: u64 = 256 * 1024;
/// Recently closed jobs stay in chat for a day, including after relaunch.
const SHOW_ENDED_MS: u64 = 24 * 60 * 60_000;
/// A fetch of the candidate's commit gives up after this.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
/// Reads, by code, of what the process does not say.
const NO_PROCESS: &str = "the release process is not known";
// ---- the project ---------------------------------------------------------------

fn config_of(state: &AppHandleState, slug: &str) -> Option<DoppelConfig> {
    state
        .config_store
        .lock()
        .ok()
        .map(|store| super::config_for_project(&store, slug))
}

fn project_root(state: &AppHandleState, slug: &str) -> Option<PathBuf> {
    let store = state.config_store.lock().ok()?;
    let project = store.effective_project(slug).ok().flatten()?;
    Some(project.root_path)
}

/// The harness a correction runs on: one that can be kept from pushing,
/// the project's own first (`fix_harness`). `None` when none is installed.
fn worker(
    state: &AppHandleState,
    slug: &str,
    cfg: &DoppelConfig,
) -> Option<&'static dyn HeadlessHarness> {
    fix_harness(
        resolve_strong_harness(cfg, super::project_default(state, slug)),
        &super::dispatch::installed_harnesses(),
    )
}

/// What the shared decision allows a correction now: it changes code
/// (Build) for a release (Release), and the tighter of both holds. `true`
/// when the decision defers it (the budget, the plan).
fn authority(state: &AppHandleState, svc: &DoppelService, slug: &str) -> (Authority, bool) {
    let decision = super::policy::now(state, svc, slug).decide(
        Action::Fix,
        &Subject::stages([WorkStage::Release, WorkStage::Build]),
    );
    (
        Authority::from_verdict(
            decision.verdict,
            decision.with_worker,
            isolated_worker_installed(),
        ),
        decision.verdict == Verdict::Deferred,
    )
}

/// A fix session of doppel's runs in the project.
fn fix_in_flight(ledger: &Ledger) -> bool {
    ledger
        .items
        .iter()
        .any(|i| i.dispatched && i.status == ItemStatus::Claimed)
}

/// What the project's sessions say about an outcome's own (`own`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SessionFacts {
    /// An agent session of the project other than `own` is working.
    agent_working: bool,
    /// Those of `own` that no longer work: gone, finished or failed.
    done: BTreeSet<String>,
}

fn session_facts(state: &AppHandleState, slug: &str, own: &[String]) -> SessionFacts {
    let sessions: Vec<TrackedSession> = state
        .config_store
        .lock()
        .ok()
        .and_then(|store| store.read_sessions().ok())
        .map(|s| s.sessions)
        .unwrap_or_default();
    let agents = state.agents.lock().unwrap_or_else(PoisonError::into_inner);
    facts_of(&sessions, slug, own, |id| agents.state_for(id))
}

/// [`session_facts`] on what was read. A session that is idle or waits is
/// not done: one that never commits is ended by `PREPARE_WAIT_MS`.
fn facts_of(
    sessions: &[TrackedSession],
    slug: &str,
    own: &[String],
    state_for: impl Fn(&str) -> Option<AgentState>,
) -> SessionFacts {
    let others: Vec<TrackedSession> = sessions
        .iter()
        .filter(|s| !own.contains(&s.session_id))
        .cloned()
        .collect();
    let agent_working = project_session_working(&others, slug, &state_for);
    let done = own
        .iter()
        .filter(|id| {
            sessions
                .iter()
                .find(|s| s.session_id == **id)
                .is_none_or(|s| {
                    matches!(
                        state_for(&s.session_id).or(s.last_state),
                        Some(AgentState::Completed | AgentState::Errored)
                    )
                })
        })
        .cloned()
        .collect();
    SessionFacts {
        agent_working,
        done,
    }
}

// ---- the release process ---------------------------------------------------------

/// The release process the project's own workflow files describe
/// (`rules::detect_process`), read from its checkout: at most
/// [`MAX_WORKFLOWS`] files of at most [`MAX_WORKFLOW_BYTES`], no link
/// followed. Where the workflow names no locked package, the manifest's
/// own name. Blocking.
pub(super) fn read_process(root: &Path) -> Option<ReleaseProcess> {
    let dir = root.join(".github").join("workflows");
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .ok()?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("yml") || e.eq_ignore_ascii_case("yaml"))
        })
        .collect();
    paths.sort();
    let workflows: Vec<(String, String)> = paths
        .iter()
        .take(MAX_WORKFLOWS)
        .filter(|path| {
            std::fs::symlink_metadata(path)
                .is_ok_and(|m| m.is_file() && m.len() <= MAX_WORKFLOW_BYTES)
        })
        .filter_map(|path| {
            let text = std::fs::read_to_string(path).ok()?;
            let rel = path
                .strip_prefix(root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            Some((rel, text))
        })
        .collect();
    let branch = crate::git::default_branch(&root.to_string_lossy());
    let mut process = rules::detect_process(&workflows, &branch)?;
    if process.lock_package.is_none() && process.lockfile.is_some() {
        process.lock_package = inside(root, &process.manifest)
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| rules::manifest_name(&process.manifest, &text));
    }
    Some(process)
}

/// `rel` under `root`, for a path code may use (`rules::safe_ref`).
fn inside(root: &Path, rel: &str) -> Option<PathBuf> {
    rules::safe_ref(rel).then(|| root.join(rel))
}

// ---- accepting ---------------------------------------------------------------------

/// What [`accept_in`] says, and the outcome it opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AcceptReply {
    /// The receipt, the one already open, or why not: made by code.
    pub text: String,
    /// Opened now: read at once.
    pub opened: Option<String>,
}

/// Persist the terms read from an order or confirmed by the owner.
/// The chat schedules the first check after its receipt is committed.
pub(super) fn accept_in(
    store: &DoppelStore,
    slug: &str,
    root: Option<&Path>,
    terms: DelegationTerms,
    source: OutcomeSource,
    now: u64,
) -> Result<AcceptReply, String> {
    if terms.project_slug != slug {
        return Err("these terms are for another project".to_string());
    }
    if rules::version_token(&terms.version).as_deref() != Some(terms.version.as_str()) {
        return Err("say the version as 0.3.0".to_string());
    }
    let new = NewOutcome {
        process: root.and_then(read_process),
        terms,
        source,
    };
    let accepted = store
        .accept_outcome(slug, &new, now)
        .map_err(|e| e.to_string())?;
    Ok(match accepted {
        Accepted::New(o) => AcceptReply {
            text: rules::receipt(&o, now),
            opened: Some(o.id.clone()),
        },
        Accepted::Existing(o) => AcceptReply {
            text: format!(
                "I'm on this already: {}. {}",
                o.title(),
                rules::step_line(&o)
            ),
            opened: None,
        },
        Accepted::Refused(why) => AcceptReply {
            text: format!("I can't take this on: {why}."),
            opened: None,
        },
    })
}

// ---- reading what an outcome looks at ------------------------------------------------

/// The open pull requests, every base.
async fn read_open(root: &Path) -> Read<Vec<ReleaseCandidate>> {
    let args = [
        "pr", "list", "--state", "open", "--limit", "100", "--json", PR_FIELDS,
    ];
    match gh_json(gh::run(root, &args).await) {
        Ok(json) if json.is_array() => Read::Seen(rules::parse_candidates(&json)),
        Ok(_) => Read::Blind("the list of pull requests did not read".to_string()),
        Err(why) => Read::Blind(why),
    }
}

/// Pull request `number`, whatever its state.
async fn read_pr(root: &Path, number: u64) -> Read<ReleaseCandidate> {
    let n = number.to_string();
    match gh_json(gh::run(root, &["pr", "view", &n, "--json", PR_FIELDS]).await) {
        Ok(json) => rules::parse_candidate(&json).map_or_else(
            || Read::Blind(format!("#{number} did not read")),
            Read::Seen,
        ),
        Err(why) => Read::Blind(why),
    }
}

/// The checks of pull request `number` at its newest commit.
async fn read_checks(root: &Path, number: u64) -> Read<CiRead> {
    let n = number.to_string();
    let args: [&str; 5] = ["pr", "view", &n, "--json", "headRefOid,statusCheckRollup"];
    match gh_json(gh::run(root, &args).await) {
        Ok(json) => rules::read_ci(&json).map_or_else(
            || Read::Blind("its checks did not read".to_string()),
            Read::Seen,
        ),
        Err(why) => Read::Blind(why),
    }
}

/// File `path` at commit `sha` on GitHub; `Ok(None)` when there is none.
async fn content(root: &Path, path: &str, sha: &str) -> Result<Option<String>, String> {
    if !rules::safe_ref(path) || !rules::is_sha(sha) {
        return Err(format!("`{path}` is no path I read"));
    }
    let api = format!("repos/{{owner}}/{{repo}}/contents/{path}?ref={sha}");
    match gh::run(root, &["api", "-H", RAW, &api]).await {
        Ok(out) if out.ok => Ok(Some(out.stdout)),
        Ok(out) if out.stderr.contains("HTTP 404") => Ok(None),
        other => Err(gh_json(other)
            .err()
            .unwrap_or_else(|| "GitHub did not answer".to_string())),
    }
}

/// The process's files at commit `head`.
async fn read_files(root: &Path, process: &ReleaseProcess, head: &str) -> FilesRead {
    let manifest_text = content(root, &process.manifest, head).await;
    let manifest = match &manifest_text {
        Ok(text) => Read::Seen(
            text.as_deref()
                .and_then(|t| rules::manifest_version(&process.manifest, t)),
        ),
        Err(why) => Read::Blind(why.clone()),
    };
    let lock = match &process.lockfile {
        None => None,
        Some(path) => {
            let package = process.lock_package.clone().or_else(|| {
                manifest_text
                    .as_ref()
                    .ok()
                    .and_then(Option::as_deref)
                    .and_then(|t| rules::manifest_name(&process.manifest, t))
            });
            Some(match (content(root, path, head).await, package) {
                (Err(why), _) => Read::Blind(why),
                (Ok(None), _) => Read::Seen(None),
                (Ok(Some(text)), Some(package)) => {
                    Read::Seen(rules::lock_version(path, &text, &package))
                }
                (Ok(Some(_)), None) => {
                    Read::Blind(format!("which package `{path}` locks is not known"))
                }
            })
        }
    };
    let changelog = match &process.changelog {
        None => None,
        Some(path) => Some(match content(root, path, head).await {
            Ok(text) => Read::Seen(rules::read_changelog(text.as_deref())),
            Err(why) => Read::Blind(why),
        }),
    };
    FilesRead {
        head: head.to_string(),
        manifest,
        lock,
        changelog,
    }
}

/// One line of `git <args>` output in `path`; `None` when it failed.
fn git_text(path: &str, args: &[&str]) -> Option<String> {
    let out = crate::git::git_cmd(path).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A preparation's worktree, read by `git` alone, never by what its
/// session said. `Blind` when the worktree is gone or not on the
/// preparation's own branch; `None` when git did not answer now. Blocking.
fn read_prepared(
    worktree: &str,
    p: &PreparedCorrection,
    process: &ReleaseProcess,
    session_done: bool,
) -> Option<Read<PreparedRead>> {
    if !Path::new(worktree).is_dir() {
        return Some(Read::Blind("its worktree is gone".to_string()));
    }
    let head = git_text(worktree, &["rev-parse", "HEAD"])?
        .trim()
        .to_string();
    if !rules::is_sha(&head) || !rules::is_sha(&p.against_head) {
        return None;
    }
    let branch = git_text(worktree, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .map(|b| b.trim().to_string());
    let own = branch.is_some_and(|b| b == p.branch || b.ends_with(&format!("/{}", p.branch)));
    if !own {
        return Some(Read::Blind(
            "its worktree is not on its own branch".to_string(),
        ));
    }
    // Tracked changes only: what the worktree was given (`.env` and the
    // like) is no part of the correction.
    let dirty = !git_text(worktree, &["status", "--porcelain", "--untracked-files=no"])?
        .trim()
        .is_empty();
    let starts_from_candidate = head == p.against_head
        || crate::git::git_cmd(worktree)
            .args([
                "merge-base",
                "--is-ancestor",
                p.against_head.as_str(),
                head.as_str(),
            ])
            .output()
            .is_ok_and(|o| o.status.success());
    let changed: Vec<String> = if head == p.against_head {
        Vec::new()
    } else {
        git_text(
            worktree,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                &p.against_head,
                &head,
            ],
        )?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
    };
    let show = |file: &str| git_text(worktree, &["show", &format!("{head}:{file}")]);
    let manifest =
        show(&process.manifest).and_then(|t| rules::manifest_version(&process.manifest, &t));
    let lock = match (&process.lockfile, &process.lock_package) {
        (Some(path), Some(package)) => {
            show(path).and_then(|t| rules::lock_version(path, &t, package))
        }
        _ => None,
    };
    let changelog = process
        .changelog
        .as_deref()
        .map_or_else(ChangelogRead::default, |path| {
            rules::read_changelog(show(path).as_deref())
        });
    Some(Read::Seen(PreparedRead {
        head,
        dirty,
        starts_from_candidate,
        changed,
        manifest,
        lock,
        changelog,
        session_done,
    }))
}

/// Everything one reconciliation of `o` looks at, read together: the
/// candidate first, then its files and checks at its head, then the
/// preparation in flight.
async fn observe(root: &Path, o: &Outcome, facts: &SessionFacts, now: u64) -> Observation {
    let mut obs = Observation {
        at_ms: now,
        open: Read::Blind(NO_PROCESS.to_string()),
        bound: None,
        files: None,
        ci: None,
        prepared: None,
        agent_working: facts.agent_working,
    };
    let Some(process) = o.terms.process.clone() else {
        return obs;
    };
    obs.open = read_open(root).await;
    if let Some(n) = rules::bound_number(o) {
        obs.bound = Some(read_pr(root, n).await);
    }
    if let Choice::One { candidate, .. } = rules::choose_candidate(o, &obs.open, obs.bound.as_ref())
    {
        obs.files = Some(read_files(root, &process, &candidate.head_sha).await);
        obs.ci = Some(read_checks(root, candidate.number).await);
    }
    if let Some(p) = o.prepared.clone().filter(|p| p.state.in_flight())
        && let Some(worktree) = p.worktree.clone()
    {
        let done = p.session.as_ref().is_none_or(|s| facts.done.contains(s));
        obs.prepared = tauri::async_runtime::spawn_blocking(move || {
            read_prepared(&worktree, &p, &process, done)
        })
        .await
        .ok()
        .flatten();
    }
    obs
}

// ---- reconciling ---------------------------------------------------------------------

/// One of doppel's lines in the thread. `urgent`: the date is close or
/// missed, the one case that interrupts.
fn line(text: String, urgent: bool, now: u64) -> ThreadMessage {
    ThreadMessage {
        at_ms: now,
        role: ThreadRole::Doppel,
        text,
        urgent,
        ..ThreadMessage::default()
    }
}

fn post(svc: &DoppelService, slug: &str, tells: &[OutcomeTell], now: u64) {
    for t in tells {
        svc.post_message(slug, line(t.text.clone(), t.urgent, now));
    }
}

/// Only the shared attempt determines whether a draft started. A launch
/// receipt proves the session exists, never that its changes are correct.
fn apply_launch(o: &mut Outcome, attempt: &Attempt, now: u64) -> bool {
    let Some(p) = o.prepared.as_ref().filter(|p| {
        p.state == PreparedState::Starting
            && p.attempt_id == Some(attempt.id)
            && attempt.action == AttemptAction::Fix
            && attempt.subject == format!("release:{}:{}", p.candidate, p.version)
            && attempt.target == p.against_head
    }) else {
        return false;
    };
    let key = p.key.clone();
    match attempt.state {
        AttemptState::Verified if attempt.evidence.branch.as_ref() == Some(&p.branch) => {
            let (Some(path), Some(session), Some(kind)) = (
                &attempt.evidence.external,
                &attempt.evidence.session,
                p.harness,
            ) else {
                return false;
            };
            rules::prepared_started(o, &key, path.clone(), session.clone(), kind, now)
        }
        AttemptState::Cancelled | AttemptState::Failed => rules::prepare_failed(
            o,
            &key,
            attempt
                .note
                .as_deref()
                .unwrap_or("the correction did not start"),
            now,
        ),
        _ => false,
    }
}

/// An outcome taken on while its process was unknown learns it from the
/// workflow files, once they describe one.
async fn adopt(svc: &DoppelService, slug: &str, root: &Path, id: &str) -> bool {
    let Some(o) = svc.store().outcome(slug, id) else {
        return false;
    };
    if o.terms.process.is_some() || !o.state.is_live() {
        return false;
    }
    let dir = root.to_path_buf();
    let Some(process) = tauri::async_runtime::spawn_blocking(move || read_process(&dir))
        .await
        .ok()
        .flatten()
    else {
        return false;
    };
    let now = now_ms();
    let written = svc.store().update_outcome(slug, id, now, |o| {
        o.terms.process.is_none() && rules::adopt_process(o, process.clone(), now)
    });
    matches!(written, Ok(Updated::Changed(_)))
}

/// Read outcome `id` and bring its record up to what was seen
/// (`rules::reconcile`), then post what it owes. The read is applied only
/// to the record it was made for: one that changed meanwhile (a control,
/// a launch) is read again, at most twice. Returns whether it changed.
async fn reconcile_one<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: &str,
    root: &Path,
    id: &str,
) -> bool {
    let mut changed = adopt(svc, slug, root, id).await;
    for _ in 0..2 {
        let Some(before) = svc.store().outcome(slug, id) else {
            return changed;
        };
        if !before.state.is_live() || before.state == OutcomeState::Paused {
            return changed;
        }
        if let Some(attempt) = before
            .prepared
            .as_ref()
            .filter(|p| p.state == PreparedState::Starting)
            .and_then(|p| p.attempt_id)
            .and_then(|key| svc.store().attempt(slug, key))
            .filter(|a| a.state.is_terminal())
        {
            let now = now_ms();
            if matches!(
                svc.store()
                    .update_outcome(slug, id, now, |o| apply_launch(o, &attempt, now)),
                Ok(Updated::Changed(_))
            ) {
                changed = true;
                continue;
            }
        }
        let facts = session_facts(&app.state::<AppHandleState>(), slug, &before.sessions());
        let obs = observe(root, &before, &facts, now_ms()).await;
        let (authority, _) = authority(&app.state::<AppHandleState>(), svc, slug);
        let mut tells: Vec<OutcomeTell> = Vec::new();
        let mut stale = false;
        let written = svc.store().update_outcome(slug, id, obs.at_ms, |cur| {
            if *cur != before {
                stale = true;
                return false;
            }
            let r = rules::reconcile(cur, &obs, authority);
            if !r.changed {
                return false;
            }
            *cur = r.outcome;
            tells = r.tells;
            true
        });
        if stale {
            continue;
        }
        return match written {
            Ok(Updated::Changed(_)) => {
                post(svc, slug, &tells, obs.at_ms);
                true
            }
            Ok(_) => changed,
            Err(e) => {
                warn!(project = slug, outcome = id, error = %e, "doppel: an outcome was not written");
                changed
            }
        };
    }
    changed
}

/// Read outcome `id` now, in the background: after it was accepted, or
/// the owner acted on it.
pub(super) fn reconcile_soon<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: &str,
    id: &str,
) {
    let (svc, app, slug, id) = (svc.clone(), app.clone(), slug.to_string(), id.to_string());
    tauri::async_runtime::spawn(async move {
        let Some(root) = project_root(&app.state::<AppHandleState>(), &slug) else {
            return;
        };
        if reconcile_one(&svc, &app, &slug, &root, &id).await {
            super::notify(&app, &slug);
        }
    });
}

/// Bring the project's outcomes whose next read is due up to now. Called
/// once per heartbeat (`duties::after_beat`); free: `gh` and `git` reads,
/// no model. A paused project is left as it is.
pub(super) async fn after_beat<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: &str,
    root: &Path,
    cfg: &DoppelConfig,
) {
    if !cfg.enabled || cfg.paused || svc.ledger(slug).paused {
        return;
    }
    let due = svc.store().outcomes_due(slug, now_ms());
    let mut changed = false;
    for o in due.iter().take(rules::MAX_LIVE_OUTCOMES) {
        changed |= reconcile_one(svc, app, slug, root, &o.id).await;
    }
    if changed {
        super::notify(app, slug);
    }
}

// ---- preparing a correction ------------------------------------------------------------

/// What the picker (or the launch) read about the project now.
#[derive(Debug, Clone, Copy)]
struct Live {
    budget: Budget,
    agent_working: bool,
    look_running: bool,
}

/// Everything `rules::prepare_gate` weighs, read now.
fn context(
    svc: &DoppelService,
    state: &AppHandleState,
    slug: &str,
    cfg: &DoppelConfig,
    ledger: &Ledger,
    live: Live,
    now: u64,
) -> PrepareContext {
    let (authority, deferred) = authority(state, svc, slug);
    let harness = worker(state, slug, cfg).map(|h| h.kind());
    let all = svc.store().outcomes(slug, OutcomeFilter::All);
    PrepareContext {
        enabled: cfg.enabled,
        paused: cfg.paused || ledger.paused,
        authority,
        budget: live.budget,
        backing_off: deferred || svc.backing_off(cfg, harness),
        agent_working: live.agent_working,
        busy: live.look_running || fix_in_flight(ledger) || rules::preparing(&all),
        prepares_today: rules::prepares_since(&all, now),
        now_ms: now,
    }
}

/// The picker's due outcome steps in `slug` (`pick::rank` appends them to
/// the duties' candidates; their duty id is `rules::step_id`).
pub(super) fn candidates(
    store: &DoppelStore,
    slug: &str,
    now: u64,
    offset_min: i32,
) -> Vec<Candidate> {
    rules::step_candidates(&store.outcomes(slug, OutcomeFilter::Live), now, offset_min)
}

/// The picker's `duty_id` is an outcome's step: [`check`] and [`start`]
/// handle it, not the duty step.
pub(super) fn owns(duty_id: &str) -> bool {
    rules::parse_step_id(duty_id).is_some()
}

/// Whether the outcome step `duty_id` may start now (`pick::pick_in`'s step
/// gate): `Go` when every limit lets it; a question, a deferral or a
/// refusal is written onto the outcome (`Written`), and the step leaves
/// the picker until then.
#[allow(clippy::too_many_arguments)]
pub(super) fn check(
    svc: &DoppelService,
    state: &AppHandleState,
    slug: &str,
    cfg: &DoppelConfig,
    ledger: &Ledger,
    duty_id: &str,
    project: &ProjectBudget,
    now: u64,
) -> StepCheck {
    let Some(id) = rules::parse_step_id(duty_id) else {
        return StepCheck::Skip;
    };
    let live = Live {
        budget: project.budget,
        agent_working: project.session_working,
        look_running: project.look_running,
    };
    let ctx = context(svc, state, slug, cfg, ledger, live, now);
    let mut tells: Vec<OutcomeTell> = Vec::new();
    let mut go = false;
    let written = svc.store().update_outcome(slug, id, now, |o| {
        let gate = rules::prepare_gate(o, &ctx);
        go = matches!(gate, PrepareGate::Go(_));
        if go {
            return false;
        }
        let before = o.clone();
        tells.extend(rules::apply_gate(o, &gate, now));
        *o != before
    });
    match written {
        Ok(Updated::Changed(_)) => {
            post(svc, slug, &tells, now);
            StepCheck::Written
        }
        Ok(_) if go => StepCheck::Go,
        Ok(_) => StepCheck::Skip,
        Err(e) => {
            warn!(project = slug, outcome = id, error = %e, "doppel: an outcome step was not gated");
            StepCheck::Skip
        }
    }
}

/// Start what the picker chose for `duty_id` (`pick::start`, for the steps
/// [`owns`] says are an outcome's).
pub(super) fn start<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: String,
    duty_id: String,
) {
    let Some(id) = rules::parse_step_id(&duty_id).map(str::to_string) else {
        return;
    };
    let (svc, app) = (svc.clone(), app.clone());
    tauri::async_runtime::spawn(async move {
        if prepare(&svc, &app, &slug, &id).await {
            super::notify(&app, &slug);
        }
    });
}

/// A preparation reserved in the record, and what its launch needs.
struct Reserved {
    claim: Claim,
    source: SourceRef,
    revision: u32,
    target: PrepareTarget,
    branch: String,
    brief: String,
    title: String,
    harness: &'static dyn HeadlessHarness,
    model: Option<ModelOverride>,
    root: PathBuf,
}

/// Decide again from what holds now and reserve the preparation in the
/// record, before anything is made. Blocking.
fn reserve<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: &str,
    id: &str,
) -> Option<Reserved> {
    let state = app.state::<AppHandleState>();
    let cfg = config_of(&state, slug)?;
    let root = project_root(&state, slug)?;
    let harness = worker(&state, slug, &cfg)?;
    let repository = delegation::repository_of(&root);
    repository.remote.as_ref()?;
    let ledger = svc.ledger(slug);
    let now = now_ms();
    let live = Live {
        budget: Budget {
            spent: svc.budget_spent(&state, &cfg),
            pace: svc.pace(&state, &cfg, Some(harness.kind())),
        },
        agent_working: session_facts(&state, slug, &[]).agent_working,
        look_running: svc.is_running(slug),
    };
    let ctx = context(svc, &state, slug, &cfg, &ledger, live, now);
    let before = svc.store().outcome(slug, id)?;
    let PrepareGate::Go(target) = rules::prepare_gate(&before, &ctx) else {
        return None;
    };
    let brief = rules::correction_brief(&before, &target)?;
    let branch = rules::correction_branch(&before, &target);
    let reference = format!("outcome:{id}#prepare");
    let source = if ctx.authority.prepare == Autonomy::Ask {
        delegation::owner_source(SourceKind::Outcome, &reference)
    } else {
        delegation::own_source(SourceKind::Outcome, &reference, false)
    };
    let request = ReserveRequest {
        repository,
        key: AttemptKey::new(
            format!("release:{}:{}", target.candidate, before.terms.version),
            AttemptAction::Fix,
            &target.head,
        ),
        source: SourceRef {
            revision: before.revision.to_string(),
            stages: vec![WorkStage::Release, WorkStage::Build],
            ..source
        },
        explicit_retry: false,
    };
    let Claimed::Start(claim) = delegation::claim(svc.store(), slug, &request, now).ok()? else {
        return None;
    };
    // A competing edit cancels the claim on drop, before any worktree exists.
    let written = svc.store().update_outcome(slug, id, now, |o| {
        if *o != before || !rules::begin_prepare(o, &target, branch.clone(), now) {
            return false;
        }
        let Some(p) = &mut o.prepared else {
            return false;
        };
        p.attempt_id = Some(claim.attempt().id);
        p.harness = Some(harness.kind());
        true
    });
    if !matches!(written, Ok(Updated::Changed(_))) {
        return None;
    }
    Some(Reserved {
        claim,
        source: request.source,
        revision: before.revision,
        target,
        branch,
        brief,
        title: before.title(),
        harness,
        model: cfg.strong.model_override(),
        root,
    })
}

/// The last check before the session: the outcome still wants exactly
/// this preparation, and the settings, the budget and the pace still let
/// it run. Blocking.
fn still_allowed<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: &str,
    id: &str,
    draft: &mut Reserved,
    candidate: &ReleaseCandidate,
    path: String,
) -> Result<(), &'static str> {
    let key = draft.target.key.as_str();
    let state = app.state::<AppHandleState>();
    let cfg = config_of(&state, slug).ok_or("the settings did not read")?;
    let ledger = svc.ledger(slug);
    let o = svc.store().outcome(slug, id).ok_or("the result is gone")?;
    if !o.state.is_live() || o.state == OutcomeState::Paused {
        return Err("the result is paused or has ended");
    }
    if !o.prepared.as_ref().is_some_and(|p| {
        p.key == key
            && p.state == PreparedState::Starting
            && p.attempt_id == Some(draft.claim.attempt().id)
    }) {
        return Err("it is no longer wanted");
    }
    if o.revision != draft.revision
        || o.held.iter().any(rules::CheckKey::in_files)
        || o.declined.iter().any(|k| k == key)
        || !o.candidate.as_ref().is_some_and(|c| c == candidate)
        || candidate.draft
        || candidate.cross_repository
        || candidate.state != PrState::Open
        || candidate.head_sha != draft.target.head
        || candidate.number != draft.target.candidate
    {
        return Err("the terms, ownership or release candidate changed");
    }
    let root = project_root(&state, slug).ok_or("the project is gone")?;
    let repo = delegation::repository_of(&root);
    if repo != draft.claim.attempt().repository || repo.remote.is_none() {
        return Err("the repository changed");
    }
    if session_facts(&state, slug, &[]).agent_working
        || fix_in_flight(&ledger)
        || svc.is_running(slug)
    {
        return Err("work is already in progress");
    }
    if !cfg.enabled || cfg.paused || ledger.paused {
        return Err("doppel is off or paused here");
    }
    let (authority, deferred) = authority(&state, svc, slug);
    if authority.prepare == Autonomy::Off || !authority.isolated_worker {
        return Err("this project's settings no longer let me");
    }
    if authority.prepare == Autonomy::Ask && !o.approved.iter().any(|k| k == key) {
        return Err("it waits for your yes");
    }
    let harness = worker(&state, slug, &cfg).map(|h| h.kind());
    if deferred
        || svc.budget_spent(&state, &cfg)
        || !svc.pace(&state, &cfg, harness).routine()
        || svc.backing_off(&cfg, harness)
    {
        return Err("the budget or the pace holds it back");
    }
    if harness != Some(draft.harness.kind()) {
        return Err("the isolated worker changed");
    }
    if authority.prepare == Autonomy::Ask
        && draft.source.provenance != raum_core::doppel::store::delegation::Provenance::Owner
    {
        return Err("the correction now requires your approval");
    }
    let evidence = Evidence {
        external: Some(path),
        branch: Some(draft.branch.clone()),
        pr: Some(candidate.number),
        commit: Some(candidate.head_sha.clone()),
        ..Evidence::default()
    };
    draft
        .claim
        .launch(
            &repo,
            &Overlap::Clear,
            |s| {
                if s.source == draft.source {
                    Grant::Allowed
                } else {
                    Grant::Blocked
                }
            },
            &evidence,
            now_ms(),
        )
        .map_err(|_| "the correction is no longer authorized")?;
    Ok(())
}

/// The reserved preparation did not start: record it (`prepare_failed`)
/// and say so once. Returns whether the record changed.
fn fail(svc: &DoppelService, slug: &str, id: &str, key: &str, why: &str) -> bool {
    let now = now_ms();
    let written = svc
        .store()
        .update_outcome(slug, id, now, |o| rules::prepare_failed(o, key, why, now));
    match written {
        Ok(Updated::Changed(o)) => {
            let text = format!(
                "The correction for {} {} did not start: {why}.",
                o.terms.project, o.terms.version
            );
            svc.post_message(slug, line(text, false, now));
            true
        }
        Ok(_) => false,
        Err(e) => {
            warn!(project = slug, outcome = id, error = %e, "doppel: a failed correction was not recorded");
            false
        }
    }
}

/// `git <args>` in `cwd` exited zero, within [`FETCH_TIMEOUT`], never
/// asking for a password.
async fn git_ok(cwd: &Path, args: &[&str]) -> bool {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    matches!(
        tokio::time::timeout(FETCH_TIMEOUT, cmd.status()).await,
        Ok(Ok(status)) if status.success()
    )
}

/// The candidate's commit is in the clone: fetched by id, else by its
/// branch. Nothing is pushed and no branch of the clone moves.
async fn fetch_commit(root: &Path, sha: &str, head_ref: &str) -> bool {
    let commit = format!("{sha}^{{commit}}");
    if git_ok(root, &["cat-file", "-e", &commit]).await {
        return true;
    }
    git_ok(root, &["fetch", "--no-tags", "--quiet", "origin", sha]).await;
    if git_ok(root, &["cat-file", "-e", &commit]).await {
        return true;
    }
    if rules::safe_ref(head_ref) {
        let refspec = format!("refs/heads/{head_ref}");
        git_ok(root, &["fetch", "--no-tags", "--quiet", "origin", &refspec]).await;
    }
    git_ok(root, &["cat-file", "-e", &commit]).await
}

/// Prepare outcome `id`'s correction: reserved, the candidate's head read
/// again, its commit fetched, a worktree of doppel's own made from it, the
/// last check, then a session of an agent that cannot push, started with
/// the brief code wrote. What did not start is recorded and its worktree
/// removed. Returns whether the record changed.
async fn prepare<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: &str,
    id: &str,
) -> bool {
    let reserved = {
        let (service, handle, project, result_id) =
            (svc.clone(), app.clone(), slug.to_string(), id.to_string());
        tauri::async_runtime::spawn_blocking(move || {
            reserve(&service, &handle, &project, &result_id)
        })
        .await
        .ok()
        .flatten()
    };
    let Some(r) = reserved else {
        return false;
    };
    let key = r.target.key.clone();
    // Only from the commit the checks were read at.
    match read_pr(&r.root, r.target.candidate).await {
        Read::Seen(c) if c.state == PrState::Open && c.head_sha == r.target.head => {}
        Read::Seen(_) => {
            return fail(
                svc,
                slug,
                id,
                &key,
                "its pull request changed before it started",
            );
        }
        Read::Blind(why) => return fail(svc, slug, id, &key, &why),
    }
    if !fetch_commit(&r.root, &r.target.head, &r.target.head_ref).await {
        return fail(
            svc,
            slug,
            id,
            &key,
            "the pull request's commit could not be fetched",
        );
    }
    let created = worker_worktree(app, slug, r.branch.clone(), Some(r.target.head.clone())).await;
    let created = match created {
        Ok(created) => created,
        Err(e) => {
            warn!(project = slug, outcome = id, error = %e, "doppel: a correction's worktree was not made");
            return fail(svc, slug, id, &key, "its worktree could not be made");
        }
    };
    let path = created.path.clone();
    let harness = r.harness;
    let Some(flags) = tauri::async_runtime::spawn_blocking(move || draft_flags(harness, &path))
        .await
        .ok()
        .flatten()
    else {
        discard_worktree(app, slug, &created.path).await;
        return fail(
            svc,
            slug,
            id,
            &key,
            "its agent gave no flags for work that cannot push",
        );
    };
    // A worktree can take minutes to prepare. Check the actual remote
    // head and the current owner decision again immediately before launch.
    let checked = match read_pr(&r.root, r.target.candidate).await {
        Read::Seen(candidate) => {
            let service = svc.clone();
            let handle = app.clone();
            let project = slug.to_string();
            let outcome_id = id.to_string();
            let path = created.path.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let mut draft = r;
                still_allowed(
                    &service,
                    &handle,
                    &project,
                    &outcome_id,
                    &mut draft,
                    &candidate,
                    path,
                )?;
                Ok(draft)
            })
            .await
            .unwrap_or(Err("the last check did not run"))
        }
        Read::Blind(_) => Err("the current release commit could not be checked"),
    };
    let r = match checked {
        Ok(draft) => draft,
        Err(why) => {
            discard_worktree(app, slug, &created.path).await;
            return fail(svc, slug, id, &key, why);
        }
    };
    let claim = r.claim;
    let kind = r.harness.kind();
    let launch = crate::commands::terminal::spawn_background(
        app.clone(),
        slug.to_string(),
        Some(created.path.clone()),
        kind,
        Some(r.brief),
        raum_core::provenance::PromptAuthor::Doppel,
        r.model,
        flags,
    )
    .await;
    let launch = match launch {
        Ok(launch) => launch,
        Err(e) => {
            claim.settle(
                AttemptState::Failed,
                "the session could not start",
                None,
                now_ms(),
            );
            warn!(project = slug, outcome = id, error = %e, "doppel: a correction's session did not start");
            discard_worktree(app, slug, &created.path).await;
            return fail(svc, slug, id, &key, "its session could not start");
        }
    };
    let now = now_ms();
    // A restart between these writes adopts the same session through
    // apply_launch. Only the launch is verified here, never readiness.
    let Some(attempt) = claim.settle_with(
        AttemptState::Verified,
        "isolated session started",
        None,
        Evidence {
            session: Some(launch.session_id.clone()),
            ..Evidence::default()
        },
        now,
    ) else {
        return false;
    };
    let written = svc
        .store()
        .update_outcome(slug, id, now, |o| apply_launch(o, &attempt, now));
    if !matches!(written, Ok(Updated::Changed(_))) {
        warn!(project = slug, outcome = id, session = %launch.session_id,
            "doppel: a correction's session started for a result that moved on");
        return false;
    }
    info!(project = slug, outcome = id, session = %launch.session_id, "doppel: preparing a release correction");
    let text = format!(
        "Preparing the correction for {} in a worktree of my own, on `{}` from {} of #{}. \
         Nothing is pushed.",
        r.title,
        created.branch,
        rules::short(&r.target.head),
        r.target.candidate
    );
    svc.post_message(slug, line(text, false, now));
    true
}

// ---- the job ---------------------------------------------------------------------------

/// Apply the owner's control to outcome `id` in the store
/// (`rules::control` on the record as it stands). The outcome as written,
/// and what the control did.
pub(super) fn control_in(
    store: &DoppelStore,
    slug: &str,
    id: &str,
    revision: u32,
    control: &Control,
    now: u64,
    offset_min: i32,
) -> Result<(Outcome, Controlled), String> {
    let mut result: Option<Result<Controlled, &'static str>> = None;
    let written = store
        .update_outcome(slug, id, now, |o| {
            if o.revision != revision {
                result = Some(Err("the terms changed. Review them before answering"));
                return false;
            }
            let r = rules::control(o, control, now, offset_min);
            let changed = r.as_ref().is_ok_and(|c| c.outcome != *o);
            if changed && let Ok(c) = &r {
                o.clone_from(&c.outcome);
            }
            result = Some(r);
            changed
        })
        .map_err(|e| e.to_string())?;
    let o = match written {
        Updated::Changed(o) | Updated::Unchanged(o) => *o,
        Updated::Missing => return Err("there is no such result".to_string()),
        Updated::Conflict => {
            return Err("another open result has that version already".to_string());
        }
    };
    match result {
        Some(Ok(done)) => Ok((o, done)),
        Some(Err(why)) => Err(why.to_string()),
        // An ended outcome takes no control.
        None => Err("it has ended".to_string()),
    }
}

/// [`control_in`], then its receipt in the thread and a fresh read where
/// the control asks for one.
fn apply_control<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    slug: &str,
    id: &str,
    revision: u32,
    control: &Control,
) -> Result<OutcomeView, String> {
    let now = now_ms();
    let (o, done) = control_in(
        svc.store(),
        slug,
        id,
        revision,
        control,
        now,
        local_utc_offset() / 60,
    )?;
    if let Some(text) = done.receipt {
        svc.post_message(slug, line(text, false, now));
    }
    if done.reconcile && o.state.is_live() && o.state != OutcomeState::Paused {
        reconcile_soon(svc, app, slug, id);
    }
    super::notify(app, slug);
    Ok(rules::view(&o, slug, now))
}

/// Live and recently ended jobs, oldest first.
#[tauri::command(async)]
pub fn doppel_outcomes(svc: State<'_, DoppelService>, project_slug: String) -> Vec<OutcomeView> {
    let now = now_ms();
    svc.store()
        .outcomes(
            &project_slug,
            OutcomeFilter::LiveOrUpdatedSince(now.saturating_sub(SHOW_ENDED_MS)),
        )
        .iter()
        .map(|o| rules::view(o, &project_slug, now))
        .collect()
}

/// The owner's control of outcome `id` from its job: amend its terms,
/// pause, resume, take a check over, hand it back, answer its question,
/// cancel or close it.
#[tauri::command(async)]
pub fn doppel_outcome_control<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
    revision: u32,
    control: Control,
) -> Result<OutcomeView, String> {
    apply_control(&app, &svc, &project_slug, &id, revision, &control)
}
