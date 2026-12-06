//! Review gate: the one step every pull request out of raum passes through.
//!
//! It runs **before the pull request exists**. In a raum pane `gh` is raum's
//! wrapper (`crate::gh_wrapper`): `gh pr create` (or an API call that
//! creates one) for a commit nobody reviewed yet is refused, and raum is told
//! to review that commit — [`GATE_REQUESTED_EVENT`], handled by
//! [`ReviewGateService::request_pre_pr`]. Such a run is keyed by repository
//! and branch ([`pre_pr_key`]); there is no pull request number yet. Once
//! it has passed, the same `gh pr create` goes through.
//!
//! The PR poll service is the safety net. It hands every open PR it sees to
//! [`ReviewGateService::observe`], and this module decides what that means:
//!
//! * a PR whose head the pre-PR run already reviewed takes that verdict over
//!   and is not reviewed again;
//! * a PR it has never seen starts a **run** — every configured reviewer
//!   (`[pull_requests.review_gate].reviewers`; by default one that ships —
//!   reviews, fixes, pushes — and a read-only second opinion) is executed
//!   headless in the PR's worktree, one after the other, on whichever agent
//!   harness the user has installed;
//! * a reviewed PR whose head moved starts another run when `rerun_on_push`
//!   is on;
//! * everything else is left alone.
//!
//! Reviewers are plain background processes, not panes: stdout and stderr go
//! to a log file under `state/review-gate-logs/`, and the state of the run is
//! pushed to the frontend as `github-review-gate-changed`, where the GitHub
//! tab renders it. Records persist in `state/review-gates.json`, so a restart
//! neither forgets a verdict nor re-reviews a PR.
//!
//! "Mergeable only afterwards" is raum's own: the merge button and
//! [`super::merge::github_pr_merge`] (see [`ReviewGateService::merge_gate`])
//! read the same record, and `raum gate status` tells agents. raum posts
//! nothing to GitHub; making GitHub itself refuse a merge is the platform's
//! job (branch protection, required reviews and checks).
//!
//! The GitHub integration feeds the net from worktree PR sightings and
//! eligible Dependabot candidates; the pre-PR path needs no GitHub at all.
//!
//! A branch doppel's fix runs on is reviewed [`GatePosture::Isolated`],
//! before its pull request and after: raum's isolated flags only, never a
//! reviewer's own, so no reviewer can push; one whose harness cannot be
//! isolated for its role is skipped and the record says so.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use raum_core::AgentKind;
use raum_core::config::{GateReviewer, GateRole, ReviewGateConfig};
use raum_core::doppel::harness::worker_git_dirs;
use raum_core::review::gate::{
    GatePosture, GatePromptVars, GateVerdict, IsolatedRun, can_review_isolated, gate_harnesses,
    parse_verdict, render_gate_command, render_isolated_gate_command, resolve_harnesses,
};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};
use tracing::{info, warn};

use super::gh;
use super::types::{
    CheckBucket, ChecksSummary, PrTransitionKind, PrTransitionPayload, PullRequest, RawPr,
};
use crate::git::git_cmd;
use crate::state::AppHandleState;

/// How much of a reviewer's log is read back: enough for the verdict line and
/// for the tail the UI shows, without loading a runaway transcript.
const LOG_TAIL_BYTES: u64 = 64 * 1024;

/// Event raum's `gh` wrapper sends over the event socket when `gh pr create`
/// met a commit the gate has not reviewed: `{path, branch, head, base?}`.
/// Like the other `Raum…` events it never reaches a state machine.
pub(crate) const GATE_REQUESTED_EVENT: &str = "RaumGateRequested";

/* ---------- wire types (mirrored by `frontend/src/lib/githubTypes.ts`) ---------- */

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GateStatus {
    Running,
    Passed,
    /// A reviewer answered `FAIL`.
    Failed,
    /// A reviewer crashed, timed out or never gave a verdict.
    Error,
    /// The user waved this head through.
    Overridden,
    /// Opened before the gate was switched on; never reviewed automatically.
    Exempt,
}

impl GateStatus {
    /// The states that keep a pull request from merging.
    pub fn blocks_merge(self) -> bool {
        matches!(self, Self::Running | Self::Failed | Self::Error)
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ReviewerStatus {
    Queued,
    Running,
    Passed,
    Failed,
    Error,
    /// Not run: an isolated run's reviewer whose harness cannot be kept
    /// from pushing. Neither passes nor blocks.
    Skipped,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewerRun {
    pub id: String,
    pub label: String,
    /// The harness this run resolved to — an automatic reviewer's pick
    /// included. `None` when no agent harness is installed at all.
    pub harness: Option<AgentKind>,
    pub status: ReviewerStatus,
    /// Unix milliseconds.
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    /// Why it errored, in a sentence. `None` for a clean pass or fail.
    pub detail: Option<String>,
    /// The transcript on disk — agents and the user can read it directly.
    pub log_path: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReviewGate {
    /// `host/owner/repo#number`; before the pull request exists
    /// [`pre_pr_key`].
    pub key: String,
    /// The pull request; `0` before it exists.
    pub number: u64,
    /// Worktree the reviewers run in.
    pub path: String,
    /// The PR's head branch. A worktree can hold records of several pull
    /// requests (the main checkout switches branches); `raum gate status`
    /// tells them apart by the branch checked out. `None` in records written
    /// before it was kept.
    #[serde(default)]
    pub branch: Option<String>,
    pub status: GateStatus,
    /// PR head when the run started.
    pub head_sha: String,
    /// The worktree commit the run vouches for ([`reviewed_head`]) — differs
    /// from `head_sha` when a reviewer committed fixes.
    pub reviewed_sha: Option<String>,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub reviewers: Vec<ReviewerRun>,
    /// How the reviewers ran: [`GatePosture::Isolated`] on a branch doppel's
    /// fix runs on.
    #[serde(default)]
    pub posture: GatePosture,
}

impl ReviewGate {
    /// A run that never finished: cut off by raum's exit or a crash and
    /// loaded as such ([`load_records`]). Every finished run, errors
    /// included, has `finished_at`.
    pub(crate) fn interrupted(&self) -> bool {
        self.status == GateStatus::Error && self.finished_at.is_none()
    }
}

/// `github-review-gate-changed`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GateChangedPayload {
    /// The record's [`ReviewGate::key`]. One worktree path can hold records of
    /// several pull requests, so the frontend files them by key.
    pub key: String,
    pub path: String,
    pub gate: Option<ReviewGate>,
}

/// Everything the frontend needs to seed its store.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GateSnapshot {
    /// The gate is switched on and has at least one reviewer to run.
    pub active: bool,
    /// New commits are reviewed again, so a verdict covers only the commits
    /// it was given for.
    pub rerun_on_push: bool,
    pub gates: Vec<ReviewGate>,
}

/* ---------- pure decisions ---------- */

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Decision {
    /// Nothing to do for this sighting.
    Nothing,
    /// Never seen: find out whether it predates the gate, then run or exempt.
    FirstSight,
    /// Review (again).
    Start,
    /// The PR is merged or closed — forget it.
    Forget,
}

/// What a sighting of `pr` means, given what the gate already knows.
pub(super) fn decide(
    cfg: &ReviewGateConfig,
    record: Option<&ReviewGate>,
    pr: &PullRequest,
) -> Decision {
    if pr.state != "OPEN" {
        return if record.is_some() {
            Decision::Forget
        } else {
            Decision::Nothing
        };
    }
    if !cfg.is_active() || pr.is_draft {
        return Decision::Nothing;
    }
    let Some(rec) = record else {
        return Decision::FirstSight;
    };
    if rec.interrupted() {
        // Before the exempt check: a run the user started on an exempt pull
        // request and raum's exit cut off runs again, not back to exempt.
        return Decision::Start;
    }
    match rec.status {
        GateStatus::Running | GateStatus::Exempt => Decision::Nothing,
        _ if cfg.rerun_on_push && head_moved(rec, &pr.head_ref_oid) => Decision::Start,
        _ => Decision::Nothing,
    }
}

/// True when `head` is a commit the last run never looked at. A head equal to
/// `reviewed_sha` is the reviewer's own pushed fix, not new work — treating it
/// as new would make the gate review itself in a loop.
fn head_moved(rec: &ReviewGate, head: &str) -> bool {
    !head.is_empty() && head != rec.head_sha && rec.reviewed_sha.as_deref() != Some(head)
}

fn gate_blocker(gate: Option<&ReviewGate>) -> Option<String> {
    match gate {
        None => Some("The review gate has not run for this pull request yet.".to_string()),
        Some(gate) if gate.status.blocks_merge() => Some(format!(
            "The review gate has not passed. {}.",
            describe(gate)
        )),
        Some(_) => None,
    }
}

pub(super) fn candidate_merge_blocker(gate: Option<&ReviewGate>, head: &str) -> Option<String> {
    worktree_merge_blocker(gate, head, true)
}

/// Why a pull request whose head is `head` may not merge, given its gate
/// record. With `rerun_on_push` a verdict covers only the commits it was
/// given for: a head pushed since is unreviewed until its own run. Without
/// it, later commits are not reviewed and the last verdict stands (see
/// `docs/github-integration.md`).
pub(super) fn worktree_merge_blocker(
    gate: Option<&ReviewGate>,
    head: &str,
    rerun_on_push: bool,
) -> Option<String> {
    gate_blocker(gate).or_else(|| {
        gate.filter(|g| rerun_on_push && g.status != GateStatus::Exempt && head_moved(g, head))
            .map(|_| "The review gate has not passed for this commit.".to_string())
    })
}

/// Fold the reviewers' results into the run's status. Anything unanswered
/// counts as an error, never as a pass.
pub(super) fn rollup(reviewers: &[ReviewerRun]) -> GateStatus {
    // A skipped reviewer neither passes nor blocks; none that ran is no pass.
    let ran: Vec<&ReviewerRun> = reviewers
        .iter()
        .filter(|r| r.status != ReviewerStatus::Skipped)
        .collect();
    if ran.iter().any(|r| r.status == ReviewerStatus::Error) {
        GateStatus::Error
    } else if ran.iter().any(|r| r.status == ReviewerStatus::Failed) {
        GateStatus::Failed
    } else if !ran.is_empty() && ran.iter().all(|r| r.status == ReviewerStatus::Passed) {
        GateStatus::Passed
    } else {
        GateStatus::Error
    }
}

/// What an isolated run's record says when no reviewer is left to run.
pub(super) const NO_ISOLATED_REVIEWER: &str = "No reviewer could run without push access.";

/// How each reviewer of a run starts: `None` = it runs; `Some((status,
/// detail))` = it is recorded as that and never started. In an isolated run
/// a reviewer whose harness cannot be isolated for its role is skipped; when
/// that leaves none, every one is an error saying so.
pub(super) fn reviewer_starts(
    posture: GatePosture,
    reviewers: &[&GateReviewer],
    harnesses: &[Option<AgentKind>],
) -> Vec<Option<(ReviewerStatus, String)>> {
    if posture == GatePosture::Normal {
        return vec![None; reviewers.len()];
    }
    let runs: Vec<bool> = reviewers
        .iter()
        .zip(harnesses)
        .map(|(r, h)| h.is_some_and(|kind| can_review_isolated(kind, r.role)))
        .collect();
    if !runs.contains(&true) {
        return vec![
            Some((ReviewerStatus::Error, NO_ISOLATED_REVIEWER.to_string()));
            reviewers.len()
        ];
    }
    runs.iter()
        .zip(harnesses)
        .map(|(runs, harness)| {
            (!runs).then(|| {
                let name = harness.map_or("This reviewer", harness_name);
                (
                    ReviewerStatus::Skipped,
                    format!(
                        "{name} cannot be kept from pushing, so it does not review doppel's fixes."
                    ),
                )
            })
        })
        .collect()
}

/// The worktree commit a run vouches for, from the reviewer that ran last
/// and the worktree `HEAD` before and after it. The worktree is shared with
/// whoever works on the branch, so `HEAD` can move under a reviewer for
/// reasons of its own. A shipping reviewer vouches for `after` only when
/// every commit between the two is provably its own (`own_commits`, see
/// [`commits_made_by`]) — fixing is its job; anything else, and a read-only
/// reviewer always, vouches only for the commit it was handed. A head it
/// does not vouch for counts as new and is reviewed again once pushed.
pub(super) fn reviewed_head(
    role: GateRole,
    before: Option<String>,
    after: Option<String>,
    own_commits: bool,
) -> Option<String> {
    match role {
        GateRole::Ship if own_commits => after,
        GateRole::Ship | GateRole::Review => before,
    }
}

/// A reviewer's result from how its process ended and what it printed.
pub(super) fn outcome(exit_ok: bool, output: &str) -> (ReviewerStatus, Option<String>) {
    match (parse_verdict(output), exit_ok) {
        (Some(GateVerdict::Fail), _) => (ReviewerStatus::Failed, None),
        (Some(GateVerdict::Pass), true) => (ReviewerStatus::Passed, None),
        (_, false) => (
            ReviewerStatus::Error,
            Some("The reviewer exited with an error.".to_string()),
        ),
        (None, true) => (
            ReviewerStatus::Error,
            Some("The reviewer finished without a RAUM_GATE verdict line.".to_string()),
        ),
    }
}

/// The sentence shown in a refused merge.
pub(super) fn describe(gate: &ReviewGate) -> String {
    let names = |status: ReviewerStatus| {
        gate.reviewers
            .iter()
            .filter(|r| r.status == status)
            .map(|r| r.label.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match gate.status {
        GateStatus::Running => "Review gate is running".to_string(),
        GateStatus::Passed => format!("Passed: {}", names(ReviewerStatus::Passed)),
        GateStatus::Failed => format!("Changes needed: {}", names(ReviewerStatus::Failed)),
        GateStatus::Error => format!("Did not finish: {}", names(ReviewerStatus::Error)),
        GateStatus::Overridden => "Skipped by the user in raum".to_string(),
        GateStatus::Exempt => "Opened before the review gate was enabled".to_string(),
    }
}

fn gate_key(remote: &gh::Remote, number: u64) -> String {
    format!("{}/{}/{}#{number}", remote.host, remote.owner, remote.repo).to_ascii_lowercase()
}

/// Key of a run before any pull request exists: the repository (its shared
/// git directory, so every worktree of it agrees) and the branch. Lowercase
/// like every key ([`load_records`] folds them).
pub(crate) fn pre_pr_key(git_common_dir: &str, branch: &str) -> String {
    let dir = std::fs::canonicalize(git_common_dir).map_or_else(
        |_| git_common_dir.to_string(),
        |p| p.to_string_lossy().into_owned(),
    );
    format!("pre:{dir}@{branch}").to_ascii_lowercase()
}

/// Whether `gate` speaks for commit `head`: the commit it started from, or
/// the one its reviewers left behind (a shipping reviewer's own fix).
pub(crate) fn covers(gate: &ReviewGate, head: &str) -> bool {
    !head.is_empty() && (gate.head_sha == head || gate.reviewed_sha.as_deref() == Some(head))
}

/// A finished, passing review of exactly `sha`, run Isolated, with no
/// reviewer commit on top: the only review raum's publisher pushes on
/// (plan 70, A4). Unlike [`covers`], a run still going and a reviewer's own
/// commit never count, and neither do `Overridden` or `Exempt`.
pub(crate) fn passed_exactly(gate: &ReviewGate, sha: &str) -> bool {
    !sha.is_empty()
        && gate.status == GateStatus::Passed
        && gate.finished_at.is_some()
        && gate.posture == GatePosture::Isolated
        && gate.head_sha == sha
        && gate.reviewed_sha.as_deref().is_none_or(|r| r == sha)
}

/// What a pull request's first sighting makes of the run its branch got
/// before the pull request was opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Adoption {
    /// Nothing before the PR answers for its head: decide as usual.
    None,
    /// The pre-PR run for this head is still going; look again next time.
    Wait,
    /// That run answers for the head: file it under the PR, run nothing.
    Take(ReviewGate),
}

/// The pre-PR record `pre` as the record of pull request `pr` filed under
/// `key` at `path` — when it reviewed the PR's head and is not a run raum's
/// exit cut off. A commit that passed before the PR is not reviewed again.
pub(super) fn adopt(pre: Option<&ReviewGate>, key: &str, path: &str, pr: &PullRequest) -> Adoption {
    let Some(pre) = pre.filter(|g| {
        g.branch.as_deref() == Some(pr.head_ref_name.as_str())
            && covers(g, &pr.head_ref_oid)
            && !g.interrupted()
    }) else {
        return Adoption::None;
    };
    if pre.status == GateStatus::Running {
        return Adoption::Wait;
    }
    let mut gate = pre.clone();
    gate.key = key.to_string();
    gate.number = pr.number;
    gate.path = path.to_string();
    Adoption::Take(gate)
}

/// File-name-safe form of a gate key / reviewer id.
fn slug(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/* ---------- on-disk state ---------- */

pub(crate) fn records_file() -> PathBuf {
    raum_core::paths::state_dir().join("review-gates.json")
}

fn logs_dir() -> PathBuf {
    raum_core::paths::state_dir().join("review-gate-logs")
}

/// Records as last written. A `running` record cannot be true after a restart
/// (the reviewer died with the app), so those are dropped and the PR is
/// reviewed again on its next sighting.
pub(crate) fn load_records(path: &Path) -> HashMap<String, ReviewGate> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    match serde_json::from_str::<Vec<ReviewGate>>(&raw) {
        Ok(list) => list
            .into_iter()
            .map(|mut g| {
                g.key.make_ascii_lowercase();
                if g.status == GateStatus::Running {
                    mark_interrupted(&mut g);
                }
                (g.key.clone(), g)
            })
            .collect(),
        Err(e) => {
            warn!(path = %path.display(), error = %e, "review_gate: unreadable state, starting empty");
            HashMap::new()
        }
    }
}

/// A run raum's exit (or a crash) cut off: an error that never finished,
/// every reviewer without a verdict errored. It blocks the merge, and the
/// next sighting runs it again ([`ReviewGate::interrupted`]) — even on a
/// pull request that was exempt before the user ran it.
fn mark_interrupted(gate: &mut ReviewGate) {
    gate.status = GateStatus::Error;
    gate.finished_at = None;
    for run in &mut gate.reviewers {
        if matches!(run.status, ReviewerStatus::Queued | ReviewerStatus::Running) {
            run.status = ReviewerStatus::Error;
            run.detail = Some("Stopped when raum quit".to_string());
            // Its transcript was last written when it stopped; a started
            // reviewer without an end would show a duration that keeps
            // counting.
            if run.started_at.is_some() {
                run.finished_at = std::fs::metadata(&run.log_path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .and_then(|d| u64::try_from(d.as_millis()).ok())
                    .or(run.started_at);
            }
        }
    }
}

/// Last [`LOG_TAIL_BYTES`] of a log file, lossily decoded.
fn read_tail(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map_or(0, |m| m.len());
    if len > LOG_TAIL_BYTES {
        let _ = file.seek(SeekFrom::Start(len - LOG_TAIL_BYTES));
    }
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/* ---------- service ---------- */

#[derive(Debug)]
struct Inner {
    app: tauri::AppHandle,
    records: Mutex<HashMap<String, ReviewGate>>,
    /// Live runs by gate key, each with its run id. Aborting the task drops
    /// the reviewer's child process, which is spawned `kill_on_drop` in a
    /// process group of its own ([`ReviewerGroup`]). A run writes its record
    /// only while it is still the registered one: an abort lands at the next
    /// `.await`, and a run cut short (rerun, skip, closed PR) must not
    /// overwrite the record of whatever replaced it in the meantime.
    tasks: Mutex<HashMap<String, (u64, tauri::async_runtime::JoinHandle<()>)>>,
    next_run: AtomicU64,
    /// Set by [`ReviewGateService::shutdown`]: the app is exiting, start
    /// nothing new.
    closed: std::sync::atomic::AtomicBool,
    /// Two pollers can discover the same PR while a checkout is being prepared.
    observations: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}

/// Cheap-to-clone handle stored on [`AppHandleState`].
#[derive(Debug, Clone)]
pub struct ReviewGateService {
    inner: Arc<Inner>,
}

/// Everything a run needs, captured when it starts so a config edit mid-run
/// cannot change what is being executed.
struct RunPlan {
    key: String,
    /// This run's id; see [`Inner::tasks`].
    run: u64,
    path: String,
    pr: PullRequest,
    cfg: ReviewGateConfig,
    /// Own the isolated checkout through all reviewers and status publication.
    checkout: Option<tempfile::TempDir>,
    /// One per active reviewer, in order; decided once, when the run starts.
    harnesses: Vec<Option<AgentKind>>,
    posture: GatePosture,
}

/// The agent harnesses on this machine, in the gate's order of preference.
fn installed_harnesses() -> Vec<AgentKind> {
    gate_harnesses()
        .filter(|kind| which::which(kind.binary_name()).is_ok())
        .collect()
}

fn harness_name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::ClaudeCode => "Claude Code",
        AgentKind::Codex => "Codex",
        AgentKind::OpenCode => "OpenCode",
        AgentKind::Shell => "shell",
    }
}

impl ReviewGateService {
    pub fn new(app: tauri::AppHandle) -> Self {
        let records = load_records(&records_file());
        let cut_off = records.values().any(ReviewGate::interrupted);
        let svc = Self {
            inner: Arc::new(Inner {
                app,
                records: Mutex::new(records),
                tasks: Mutex::new(HashMap::new()),
                next_run: AtomicU64::new(0),
                closed: std::sync::atomic::AtomicBool::new(false),
                observations: Mutex::new(HashMap::new()),
            }),
        };
        if cut_off {
            // On disk too: `raum gate status` and the `gh` wrapper read the
            // file, and a run that says `running` forever would keep them
            // waiting for a reviewer that died with the last app.
            svc.mutate(|_| {});
        }
        svc
    }

    pub(super) fn config(&self) -> ReviewGateConfig {
        self.inner
            .app
            .try_state::<AppHandleState>()
            .and_then(|state| {
                let store = state.config_store.lock().ok()?;
                store.read_config().ok()
            })
            .map(|cfg| cfg.pull_requests.review_gate)
            .unwrap_or_default()
    }

    /// The gate is switched on and has a reviewer.
    pub(crate) fn is_active(&self) -> bool {
        self.config().is_active()
    }

    fn record(&self, key: &str) -> Option<ReviewGate> {
        self.inner.records.lock().ok()?.get(key).cloned()
    }

    /// The record of pull request `number` reviewed at `path` — or, without a
    /// number, the newest record for `path`. A path can hold several: the
    /// main checkout switches branches, and the record of a PR whose branch
    /// left it stays until that PR is seen closed.
    fn record_for_path(&self, path: &str, number: Option<u64>) -> Option<ReviewGate> {
        let records = self.inner.records.lock().ok()?;
        records
            .values()
            .filter(|g| g.path == path && number.is_none_or(|n| g.number == n))
            .max_by_key(|g| g.started_at)
            .cloned()
    }

    /// Store `gate`, persist the whole set and tell the frontend.
    fn put(&self, gate: ReviewGate) {
        let payload = GateChangedPayload {
            key: gate.key.clone(),
            path: gate.path.clone(),
            gate: Some(gate.clone()),
        };
        self.mutate(|records| {
            records.insert(gate.key.clone(), gate);
        });
        self.emit(payload);
    }

    fn mutate(&self, change: impl FnOnce(&mut HashMap<String, ReviewGate>)) {
        let Ok(mut records) = self.inner.records.lock() else {
            warn!("review_gate: records mutex poisoned");
            return;
        };
        change(&mut records);
        let list: Vec<&ReviewGate> = records.values().collect();
        let path = records_file();
        match serde_json::to_vec_pretty(&list) {
            Ok(bytes) => {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if let Err(e) = raum_core::atomic_write(&path, &bytes) {
                    warn!(error = %e, "review_gate: persisting state failed");
                }
            }
            Err(e) => warn!(error = %e, "review_gate: encoding state failed"),
        }
    }

    fn emit(&self, payload: GateChangedPayload) {
        if let Err(e) = self.inner.app.emit("github-review-gate-changed", payload) {
            warn!(error = %e, "github-review-gate-changed emit failed");
        }
    }

    fn abort(&self, key: &str) {
        if let Ok(mut tasks) = self.inner.tasks.lock()
            && let Some((_, task)) = tasks.remove(key)
        {
            task.abort();
        }
    }

    /// Apply `change` to the record of `key` and store it — only while `run`
    /// is still the registered run for `key`. The task map stays locked
    /// throughout, so a rerun or skip cannot slip in between the check and
    /// the write. False when the run has been replaced (or the record is
    /// gone).
    fn put_if_current(&self, key: &str, run: u64, change: impl FnOnce(&mut ReviewGate)) -> bool {
        let Ok(tasks) = self.inner.tasks.lock() else {
            return false;
        };
        if tasks.get(key).is_none_or(|(id, _)| *id != run) {
            return false;
        }
        let Some(mut gate) = self.record(key) else {
            return false;
        };
        change(&mut gate);
        self.put(gate);
        drop(tasks);
        true
    }

    /// Unregister `run` once it is over, unless something replaced it.
    fn finish(&self, key: &str, run: u64) {
        if let Ok(mut tasks) = self.inner.tasks.lock()
            && tasks.get(key).is_some_and(|(id, _)| *id == run)
        {
            tasks.remove(key);
        }
    }

    /// Drop a record (PR merged or closed) and anything still running for it.
    fn forget(&self, key: &str) {
        self.abort(key);
        let mut path = None;
        self.mutate(|records| path = records.remove(key).map(|g| g.path));
        if let Some(path) = path {
            self.emit(GateChangedPayload {
                key: key.to_string(),
                path,
                gate: None,
            });
        }
    }

    fn observation_lock(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .inner
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.retain(|_, lock| lock.strong_count() > 0);
        let entry = locks.entry(key.to_string()).or_default();
        entry.upgrade().unwrap_or_else(|| {
            let lock = Arc::new(tokio::sync::Mutex::new(()));
            *entry = Arc::downgrade(&lock);
            lock
        })
    }

    /// The PR service's sighting of `pr` on the worktree at `path`.
    pub(super) async fn observe(&self, path: &str, remote: &gh::Remote, pr: &PullRequest) {
        let key = gate_key(remote, pr.number);
        let lock = self.observation_lock(&key);
        let _guard = lock.lock().await;
        if let Err(error) = self.observe_pr(key, path, pr, None).await {
            warn!(path, pr = pr.number, %error, "review_gate: observation failed");
        }
    }

    /// doppel has a green candidate but may have no worktree for its branch.
    /// Give that head the same gate decision and reviewers as a worktree PR.
    pub(super) async fn observe_dependabot(
        &self,
        root: &Path,
        remote: &gh::Remote,
        number: u64,
        url: &str,
        head: &str,
    ) -> Result<bool, String> {
        let key = gate_key(remote, number);
        let lock = self.observation_lock(&key);
        let _guard = lock.lock().await;
        let cfg = self.config();
        if !cfg.is_active()
            || self.record(&key).is_some_and(|record| {
                !record.interrupted()
                    && (!cfg.rerun_on_push
                        || matches!(record.status, GateStatus::Running | GateStatus::Exempt)
                        || !head_moved(&record, head))
            })
        {
            return Ok(false);
        }
        let Some(pr) = super::pr_service::read_pr(root, Some(url)).await? else {
            return Ok(false);
        };
        if pr.number != number || pr.head_ref_oid != head {
            return Ok(false);
        }
        self.observe_pr(key, url, &pr, Some((root, remote))).await
    }

    pub(super) fn dependabot_merged(&self, remote: &gh::Remote, number: u64) {
        let key = gate_key(remote, number);
        if self.record(&key).is_some() {
            self.forget(&key);
        }
    }

    async fn observe_pr(
        &self,
        key: String,
        path: &str,
        pr: &PullRequest,
        disposable: Option<(&Path, &gh::Remote)>,
    ) -> Result<bool, String> {
        let cfg = self.config();
        let mut record = self.record(&key);
        if disposable.is_none() && record.as_ref().is_none_or(|r| !covers(r, &pr.head_ref_oid)) {
            let pre_key = git_common_dir(path).map(|dir| pre_pr_key(&dir, &pr.head_ref_name));
            let pre = pre_key.as_deref().and_then(|k| self.record(k));
            match adopt(pre.as_ref(), &key, path, pr) {
                Adoption::None => {}
                Adoption::Wait => return Ok(false),
                Adoption::Take(gate) => {
                    info!(key = %key, "review_gate: the pull request takes over its pre-PR run");
                    if let Some(pre_key) = pre_key {
                        self.forget(&pre_key);
                    }
                    self.put(gate.clone());
                    record = Some(gate);
                }
            }
        }
        // The branch moved to another worktree: runs and lookups follow it.
        if disposable.is_none()
            && let Some(rec) = record.as_mut()
            && rec.path != path
            && rec.status != GateStatus::Running
        {
            // Filed by key, so this one update moves it in the frontend too.
            rec.path = path.to_string();
            self.put(rec.clone());
        }
        match decide(&cfg, record.as_ref(), pr) {
            Decision::Nothing => return Ok(false),
            Decision::Forget => {
                self.forget(&key);
                return Ok(false);
            }
            Decision::Start => {}
            Decision::FirstSight => {
                let cwd = disposable.map_or_else(|| Path::new(path), |(root, _)| root);
                let Some(created) = created_at_unix(cwd, &pr.url).await else {
                    // Could not tell how old the PR is; the next tick asks again.
                    return Ok(false);
                };
                if cfg.enabled_at_unix.is_some_and(|since| created < since) {
                    self.put(ReviewGate {
                        key,
                        number: pr.number,
                        path: path.to_string(),
                        branch: Some(pr.head_ref_name.clone()),
                        status: GateStatus::Exempt,
                        head_sha: pr.head_ref_oid.clone(),
                        reviewed_sha: None,
                        started_at: now_ms(),
                        finished_at: None,
                        reviewers: Vec::new(),
                        posture: GatePosture::Normal,
                    });
                    return Ok(false);
                }
            }
        }
        let checkout = if let Some((root, remote)) = disposable {
            let checkout = checkout_dependabot(root, remote, pr).await?;
            Some(checkout)
        } else {
            None
        };
        let cfg = self.config();
        if cfg.is_active() {
            self.start(key, path, pr, cfg, checkout);
            return Ok(true);
        }
        Ok(false)
    }

    /// Begin a run, replacing any run already in flight for the same PR.
    fn start(
        &self,
        key: String,
        path: &str,
        pr: &PullRequest,
        cfg: ReviewGateConfig,
        checkout: Option<tempfile::TempDir>,
    ) {
        if self.inner.closed.load(Ordering::Acquire) {
            return;
        }
        self.abort(&key);
        let posture = self.posture_for(path, &pr.head_ref_name);
        let active: Vec<&GateReviewer> = cfg.active_reviewers().collect();
        let harnesses = resolve_harnesses(&active, &installed_harnesses());
        let starts = reviewer_starts(posture, &active, &harnesses);
        let reviewers: Vec<ReviewerRun> = active
            .iter()
            .zip(&harnesses)
            .zip(&starts)
            .map(|((r, harness), start)| ReviewerRun {
                id: r.id.clone(),
                // The role is the user's word for it; the harness is what
                // actually ran, which an automatic reviewer only learns here.
                label: {
                    let name = if r.label.trim().is_empty() {
                        r.id.as_str()
                    } else {
                        r.label.trim()
                    };
                    match harness {
                        Some(kind) => format!("{name} · {}", harness_name(*kind)),
                        None => name.to_string(),
                    }
                },
                harness: *harness,
                status: start.as_ref().map_or(ReviewerStatus::Queued, |(s, _)| *s),
                started_at: None,
                finished_at: start.as_ref().map(|_| now_ms()),
                detail: start.as_ref().map(|(_, d)| d.clone()),
                log_path: logs_dir()
                    .join(format!("{}__{}.log", slug(&key), slug(&r.id)))
                    .to_string_lossy()
                    .into_owned(),
            })
            .collect();
        // Nothing can run: the record is finished, as an error that says why.
        let none_left =
            !reviewers.is_empty() && reviewers.iter().all(|r| r.status == ReviewerStatus::Error);
        self.put(ReviewGate {
            key: key.clone(),
            number: pr.number,
            path: path.to_string(),
            branch: Some(pr.head_ref_name.clone()),
            status: if none_left {
                GateStatus::Error
            } else {
                GateStatus::Running
            },
            head_sha: pr.head_ref_oid.clone(),
            reviewed_sha: None,
            started_at: now_ms(),
            finished_at: none_left.then(now_ms),
            reviewers,
            posture,
        });
        if none_left {
            warn!(key = %key, path = %path, "review_gate: no reviewer can run isolated");
            self.announce(path, pr, GateStatus::Error);
            crate::commands::doppel::publish::after_review(
                &self.inner.app,
                path,
                &pr.head_ref_name,
            );
            return;
        }
        info!(key = %key, path = %path, ?posture, "review_gate: run started");

        let run = self.inner.next_run.fetch_add(1, Ordering::Relaxed) + 1;
        let plan = RunPlan {
            key: key.clone(),
            run,
            path: path.to_string(),
            pr: pr.clone(),
            cfg,
            harnesses,
            checkout,
            posture,
        };
        let svc = self.clone();
        // Registered under the lock it spawns in: the run's first write waits
        // for the registration instead of finding itself replaced.
        let Ok(mut tasks) = self.inner.tasks.lock() else {
            warn!("review_gate: tasks mutex poisoned");
            return;
        };
        let task = tauri::async_runtime::spawn(async move { svc.run(plan).await });
        tasks.insert(key, (run, task));
    }

    /// One whole run: every reviewer in order, then the verdict.
    async fn run(&self, plan: RunPlan) {
        let RunPlan {
            key,
            run,
            path,
            pr,
            cfg,
            harnesses,
            checkout,
            posture,
        } = plan;
        let cwd = checkout
            .as_ref()
            .map_or_else(|| Path::new(&path), tempfile::TempDir::path);
        let checkout_path = cwd.to_string_lossy();
        let git_dir = git_common_dir(&checkout_path).unwrap_or_default();
        // An isolated reviewer may write only these besides its checkout.
        let git_dirs = match posture {
            GatePosture::Isolated => own_git_dir(&checkout_path)
                .map(|own| worker_git_dirs(Path::new(&git_dir), Path::new(&own)))
                .unwrap_or_default(),
            GatePosture::Normal => Vec::new(),
        };
        let isolated = (posture == GatePosture::Isolated).then_some(IsolatedRun {
            worktree: cwd,
            git_dirs: &git_dirs,
        });
        let vars = GatePromptVars {
            number: pr.number,
            title: &pr.title,
            url: &pr.url,
            branch: &pr.head_ref_name,
            base: &pr.base_ref_name,
            git_dir: &git_dir,
        };
        let timeout = Duration::from_secs(u64::from(cfg.timeout_minutes.max(1)) * 60);

        // Both reviews always run, even after the first one fails: the point
        // of a second reviewer is an independent read, not a tie-breaker.
        // Tags every reflog entry the reviewers' own git commands write, so
        // their commits can be told from anyone else's in this worktree.
        let marker = format!("raum-gate-{}", uuid::Uuid::new_v4().simple());
        let mut reviewed: Option<String> = None;
        let active: Vec<&GateReviewer> = cfg.active_reviewers().collect();
        let starts = reviewer_starts(posture, &active, &harnesses);
        for ((reviewer, harness), start) in active.into_iter().zip(harnesses).zip(starts) {
            // Recorded as skipped when the run started; never run.
            if start.is_some() {
                continue;
            }
            if !self.update_reviewer(&key, run, &reviewer.id, |r| {
                r.status = ReviewerStatus::Running;
                r.started_at = Some(now_ms());
            }) {
                self.finish(&key, run);
                return;
            }
            let before = worktree_head(&checkout_path);
            let (status, detail) = match harness {
                Some(kind) => {
                    let ctx = ReviewerCtx {
                        key: &key,
                        marker: &marker,
                        timeout,
                        isolated,
                    };
                    run_reviewer(cwd, reviewer, kind, &vars, &ctx).await
                }
                None => (
                    ReviewerStatus::Error,
                    Some("No agent harness is installed to run this reviewer.".to_string()),
                ),
            };
            let after = worktree_head(&checkout_path);
            let own = match (&before, &after) {
                (Some(before), Some(after)) => {
                    commits_made_by(&checkout_path, before, after, &marker)
                }
                _ => false,
            };
            reviewed = reviewed_head(reviewer.role, before, after, own);
            if !self.update_reviewer(&key, run, &reviewer.id, |r| {
                r.status = status;
                r.detail = detail;
                r.finished_at = Some(now_ms());
            }) {
                self.finish(&key, run);
                return;
            }
        }

        let mut gate = None;
        self.put_if_current(&key, run, |g| {
            g.status = rollup(&g.reviewers);
            g.reviewed_sha = reviewed;
            g.finished_at = Some(now_ms());
            gate = Some(g.clone());
        });
        let Some(gate) = gate else {
            self.finish(&key, run);
            return;
        };
        info!(key = %key, status = ?gate.status, "review_gate: run finished");

        self.announce(&path, &pr, gate.status);
        self.finish(&key, run);
        if gate.posture == GatePosture::Isolated {
            // A review of doppel's fix: raum's publisher takes it from here.
            crate::commands::doppel::publish::after_review(
                &self.inner.app,
                &path,
                &pr.head_ref_name,
            );
        }
    }

    /// Update reviewer `id` of run `run`. False when the run was replaced and
    /// should stop.
    fn update_reviewer(
        &self,
        key: &str,
        run: u64,
        id: &str,
        change: impl FnOnce(&mut ReviewerRun),
    ) -> bool {
        self.put_if_current(key, run, |gate| {
            if let Some(reviewer) = gate.reviewers.iter_mut().find(|r| r.id == id) {
                change(reviewer);
            }
        })
    }

    /// Route the verdict through the notification centre and nudge the PR
    /// chip, whose head may have moved if a reviewer pushed a fix.
    fn announce(&self, path: &str, pr: &PullRequest, status: GateStatus) {
        if pr.number == 0 {
            // Before the pull request: whoever ran `gh pr create` is waiting
            // on `raum gate status`, there is no PR to notify about.
            return;
        }
        let kind = match status {
            GateStatus::Passed => PrTransitionKind::GatePassed,
            GateStatus::Failed | GateStatus::Error => PrTransitionKind::GateFailed,
            _ => return,
        };
        let payload = PrTransitionPayload {
            path: path.to_string(),
            kind,
            pr: pr.clone(),
        };
        if let Err(e) = self.inner.app.emit("github-pr-transition", payload) {
            warn!(error = %e, "github-pr-transition (gate) emit failed");
        }
        self.refresh_pr(path);
    }

    fn refresh_pr(&self, path: &str) {
        if let Some(state) = self.inner.app.try_state::<AppHandleState>()
            && let Some(svc) = super::pr_service::service_handle(&state)
        {
            svc.trigger(path);
        }
    }

    /// May pull request `number`, checked out at `path`, merge now? `Ok` with
    /// the head commit the merge must be pinned to (`None` when the gate is
    /// switched off), or `Err` with why not. The head is read fresh: a push
    /// lands on GitHub before the next poll brings it to the gate, and a
    /// verdict about the previous head must not wave the new one through.
    pub(super) async fn merge_gate(
        &self,
        path: &str,
        number: u64,
    ) -> Result<Option<String>, String> {
        let cfg = self.config();
        if !cfg.is_active() {
            return Ok(None);
        }
        let head = remote_head(Path::new(path), number).await.ok_or_else(|| {
            "Could not read the pull request's head commit, so the review gate cannot tell \
             whether it was reviewed."
                .to_string()
        })?;
        let record = self.record_for_path(path, Some(number));
        match worktree_merge_blocker(record.as_ref(), &head, cfg.rerun_on_push) {
            Some(reason) => Err(reason),
            None => Ok(Some(head)),
        }
    }

    /// The heartbeat runs at the project root, which may have a different
    /// PR (or none). Look up the gate by repository and pull request.
    pub(super) fn merge_blocker_for_pr(
        &self,
        remote: &gh::Remote,
        number: u64,
        head: &str,
    ) -> Option<String> {
        let key = gate_key(remote, number);
        candidate_merge_blocker(self.record(&key).as_ref(), head)
    }

    pub(super) fn snapshot(&self) -> GateSnapshot {
        let cfg = self.config();
        let active = cfg.is_active();
        let gates = if active {
            self.inner
                .records
                .lock()
                .map(|r| r.values().cloned().collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        GateSnapshot {
            active,
            rerun_on_push: cfg.rerun_on_push,
            gates,
        }
    }

    /// The app is exiting: stop every run now, synchronously. A run cut off
    /// here stays `running` on disk, which the next launch loads as
    /// interrupted ([`load_records`]): it blocks the merge and runs again —
    /// it is never left looking passed or exempt. Each run is unregistered before its
    /// reviewers are killed, so a task still polled afterwards cannot record
    /// the killed reviewer as a verdict. The kill itself does not wait for
    /// an aborted task to be polled: the runtime may never poll it again.
    pub fn shutdown(&self) {
        self.inner.closed.store(true, Ordering::Release);
        let runs: Vec<_> = match self.inner.tasks.lock() {
            Ok(mut tasks) => tasks.drain().map(|(_, (_, task))| task).collect(),
            Err(poisoned) => poisoned
                .into_inner()
                .drain()
                .map(|(_, (_, task))| task)
                .collect(),
        };
        for task in &runs {
            task.abort();
        }
        EXITING.store(true, Ordering::SeqCst);
        kill_live_groups();
        if !runs.is_empty() {
            info!(runs = runs.len(), "review_gate: stopped for exit");
        }
    }

    /// The gate's settings changed. Switching it off stops every run; either
    /// way each visible PR is re-read so the new settings apply now.
    pub fn config_changed(&self) {
        if !self.config().is_active() {
            let keys: Vec<String> = self
                .inner
                .tasks
                .lock()
                .map(|t| t.keys().cloned().collect())
                .unwrap_or_default();
            for key in keys {
                self.forget(&key);
            }
        }
        if let Some(state) = self.inner.app.try_state::<AppHandleState>()
            && let Some(svc) = super::pr_service::service_handle(&state)
        {
            svc.trigger_project(None);
        }
    }

    /// Read the PR for `path` fresh — the manual actions must not act on a
    /// snapshot the frontend happened to hold.
    /// `gh pr create` met commit `head` of `branch`, checked out at `path`,
    /// and nobody has reviewed it: review it now, against `base` (the
    /// repository's default branch when the caller named none). No pull
    /// request, no GitHub: the run is filed under [`pre_pr_key`]. Nothing
    /// happens when the gate is off, the checkout has moved on since, or a
    /// run already answers for (or is reviewing) that commit.
    /// [`GatePosture::Isolated`] for a branch doppel's fix runs on in the
    /// repository at `path`, else `Normal`. The same before the pull request
    /// and after it: only the branch and the repository count.
    fn posture_for(&self, path: &str, branch: &str) -> GatePosture {
        use crate::commands::doppel::DoppelService;
        let app = &self.inner.app;
        let Some(doppel) = app.try_state::<DoppelService>() else {
            return GatePosture::Normal;
        };
        let projects: Vec<(String, PathBuf)> = {
            let state = app.state::<AppHandleState>();
            let Ok(store) = state.config_store.lock() else {
                return GatePosture::Normal;
            };
            store
                .list_project_slugs()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|slug| {
                    let root = store.read_project(&slug).ok().flatten()?.root_path;
                    Some((slug, root))
                })
                .collect()
        };
        gate_posture(&doppel, &projects, path, branch)
    }

    pub(crate) async fn request_pre_pr(
        &self,
        path: &str,
        branch: &str,
        head: &str,
        base: Option<&str>,
    ) {
        self.request_review(path, branch, head, base, |g| {
            covers(g, head) && !g.interrupted()
        })
        .await;
    }

    /// A review of exactly `head` for raum's publisher (plan 70, A4): as
    /// [`Self::request_pre_pr`], except that a run which only `covers` the
    /// head (a reviewer's own commit on top of the one it was handed) does
    /// not stand in for it. Nothing starts while a run of `head` is going
    /// or once one passed it exactly.
    pub(crate) async fn request_publish_review(
        &self,
        path: &str,
        branch: &str,
        head: &str,
        base: &str,
    ) {
        self.request_review(path, branch, head, Some(base), |g| {
            g.head_sha == head
                && !g.interrupted()
                && (g.status == GateStatus::Running || passed_exactly(g, head))
        })
        .await;
    }

    /// The newest review record of `branch` in the repository whose shared
    /// git directory is `common`: its run before the pull request, or the
    /// pull request's own run in the worktree at `path`.
    pub(crate) fn branch_record(
        &self,
        common: &str,
        path: &str,
        branch: &str,
    ) -> Option<ReviewGate> {
        let key = pre_pr_key(common, branch);
        let records = self.inner.records.lock().ok()?;
        records
            .values()
            .filter(|g| g.branch.as_deref() == Some(branch) && (g.key == key || g.path == path))
            .max_by_key(|g| g.started_at)
            .cloned()
    }

    /// Start a run before the pull request unless `done` says the record
    /// already answers for `head`.
    async fn request_review(
        &self,
        path: &str,
        branch: &str,
        head: &str,
        base: Option<&str>,
        done: impl Fn(&ReviewGate) -> bool,
    ) {
        let cfg = self.config();
        if !cfg.is_active() || worktree_head(path).as_deref() != Some(head) {
            return;
        }
        let Some(common) = git_common_dir(path) else {
            return;
        };
        let key = pre_pr_key(&common, branch);
        let lock = self.observation_lock(&key);
        let _guard = lock.lock().await;
        if self.record(&key).is_some_and(|g| done(&g)) {
            return;
        }
        let base = match base.map(str::trim).filter(|b| !b.is_empty()) {
            Some(base) => base.to_string(),
            None => default_branch(path),
        };
        let pr = PullRequest {
            number: 0,
            title: branch.to_string(),
            url: String::new(),
            state: "OPEN".to_string(),
            is_draft: false,
            author: None,
            base_ref_name: base,
            head_ref_name: branch.to_string(),
            head_ref_oid: head.to_string(),
            review_decision: None,
            mergeable: "UNKNOWN".to_string(),
            merge_state_status: "UNKNOWN".to_string(),
            checks: Vec::new(),
            checks_summary: ChecksSummary::default(),
            rollup: CheckBucket::Pending,
            commit_count: 0,
            updated_at: String::new(),
        };
        info!(key = %key, path, "review_gate: reviewing before the pull request opens");
        self.start(key, path, &pr, cfg, None);
    }

    async fn current_pr(&self, path: &str) -> Result<(String, PullRequest), String> {
        let remote = gh::resolve(path)
            .await
            .ok_or_else(|| "This worktree has no GitHub remote raum can talk to.".to_string())?;
        let pr = super::pr_service::fetch_pr(path)
            .await?
            .ok_or_else(|| "This branch has no pull request.".to_string())?;
        Ok((gate_key(&remote, pr.number), pr))
    }

    async fn rerun(&self, path: &str) -> Result<(), String> {
        let cfg = self.config();
        if !cfg.is_active() {
            return Err("The review gate is switched off.".to_string());
        }
        let (key, pr) = self.current_pr(path).await?;
        if pr.state != "OPEN" {
            return Err("The pull request is not open.".to_string());
        }
        let lock = self.observation_lock(&key);
        let _guard = lock.lock().await;
        self.start(key, path, &pr, cfg, None);
        Ok(())
    }

    async fn skip(&self, path: &str) -> Result<(), String> {
        let (key, pr) = self.current_pr(path).await?;
        let lock = self.observation_lock(&key);
        let _guard = lock.lock().await;
        self.abort(&key);
        let mut gate = self.record(&key).unwrap_or(ReviewGate {
            key,
            number: pr.number,
            path: path.to_string(),
            branch: Some(pr.head_ref_name.clone()),
            status: GateStatus::Overridden,
            head_sha: pr.head_ref_oid.clone(),
            reviewed_sha: None,
            started_at: now_ms(),
            finished_at: None,
            reviewers: Vec::new(),
            posture: GatePosture::Normal,
        });
        gate.status = GateStatus::Overridden;
        gate.path = path.to_string();
        gate.branch = Some(pr.head_ref_name.clone());
        gate.head_sha.clone_from(&pr.head_ref_oid);
        gate.reviewed_sha = None;
        gate.finished_at = Some(now_ms());
        // A reviewer cut short mid-run did not reach a verdict.
        for run in &mut gate.reviewers {
            if matches!(run.status, ReviewerStatus::Queued | ReviewerStatus::Running) {
                run.status = ReviewerStatus::Error;
                run.detail = Some("Stopped: the gate was skipped.".to_string());
            }
        }
        self.put(gate);
        info!(path = %path, "review_gate: skipped by the user");
        Ok(())
    }
}

/* ---------- processes ---------- */

/// Prepare the exact PR head in a disposable clone that borrows local git
/// objects. The project's worktrees, index and branch refs stay untouched.
async fn checkout_dependabot(
    root: &Path,
    remote: &gh::Remote,
    pr: &PullRequest,
) -> Result<tempfile::TempDir, String> {
    let remote_url = checkout_git(root, &["remote", "get-url", "origin"]).await?;
    let matches_origin = gh::parse_remote_url(&remote_url)
        .is_some_and(|origin| gate_key(&origin, pr.number) == gate_key(remote, pr.number));
    if !matches_origin {
        return Err("Dependabot PR does not match the project's origin".to_string());
    }
    checkout_pr_head(root, &remote_url, pr).await
}

async fn checkout_pr_head(
    root: &Path,
    remote_url: &str,
    pr: &PullRequest,
) -> Result<tempfile::TempDir, String> {
    let checkout = tempfile::Builder::new()
        .prefix("raum-dependabot-review-")
        .tempdir()
        .map_err(|e| format!("could not create review checkout: {e}"))?;
    let path = checkout.path();
    checkout_git(
        root,
        &[
            "clone",
            "--shared",
            "--no-checkout",
            "--",
            ".",
            &path.to_string_lossy(),
        ],
    )
    .await?;
    checkout_git(path, &["remote", "set-url", "origin", remote_url]).await?;
    let head_ref = format!("refs/pull/{}/head:refs/raum/review-head", pr.number);
    let base_ref = format!("refs/heads/{0}:refs/remotes/origin/{0}", pr.base_ref_name);
    checkout_git(
        path,
        &[
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "origin",
            &head_ref,
            &base_ref,
        ],
    )
    .await?;
    let head = checkout_git(path, &["rev-parse", "refs/raum/review-head"]).await?;
    if head != pr.head_ref_oid {
        return Err("Dependabot head changed before the gate could review it".to_string());
    }
    checkout_git(
        path,
        &[
            "switch",
            "--no-track",
            "-C",
            &pr.head_ref_name,
            "refs/raum/review-head",
        ],
    )
    .await?;
    Ok(checkout)
}

async fn checkout_git(cwd: &Path, args: &[&str]) -> Result<String, String> {
    let step = args[0];
    let mut cmd = tokio::process::Command::from(crate::git::git_bare());
    cmd.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .map_err(|_| format!("review checkout: git {step} timed out"))?
        .map_err(|e| format!("review checkout: could not run git {step}: {e}"))?;
    if !out.status.success() {
        return Err(format!("review checkout: git {step} failed"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// What one reviewer runs under, besides its own settings.
#[derive(Clone, Copy)]
struct ReviewerCtx<'a> {
    /// The gate key; names the log file.
    key: &'a str,
    /// This run's `GIT_REFLOG_ACTION`.
    marker: &'a str,
    timeout: Duration,
    /// Set on a branch doppel's fix runs on: raum's isolated flags, and the
    /// credentials out of the environment.
    isolated: Option<IsolatedRun<'a>>,
}

/// True when every commit in `before..after` of the worktree at `path` was
/// written by a git command that ran with `GIT_REFLOG_ACTION=<marker>` —
/// that is, by the reviewer itself. The worktree's `HEAD` reflog records
/// each new commit with the action as its prefix, and nobody else knows
/// the per-run marker. A commit someone else made or pulled in, a rewritten
/// history, a reflog that is switched off, or a git that fails: not proven.
pub(super) fn commits_made_by(path: &str, before: &str, after: &str, marker: &str) -> bool {
    if before == after {
        return true;
    }
    let git = |args: &[&str]| -> Option<String> {
        let out = git_cmd(path).args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let Some(commits) = git(&["rev-list", &format!("{before}..{after}")]) else {
        return false;
    };
    let Some(reflog) = git(&["log", "-g", "-n", "5000", "--format=%H %gs", "HEAD"]) else {
        return false;
    };
    let own: std::collections::HashSet<&str> = reflog
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, subject)| subject.starts_with(marker))
        .map(|(sha, _)| sha)
        .collect();
    let mut commits = commits.lines().peekable();
    commits.peek().is_some() && commits.all(|sha| own.contains(sha))
}

/// Run one reviewer to completion and classify how it ended.
async fn run_reviewer(
    cwd: &Path,
    reviewer: &GateReviewer,
    harness: AgentKind,
    vars: &GatePromptVars<'_>,
    ctx: &ReviewerCtx<'_>,
) -> (ReviewerStatus, Option<String>) {
    let ReviewerCtx {
        key,
        marker,
        timeout,
        isolated,
    } = *ctx;
    let error = |msg: String| (ReviewerStatus::Error, Some(msg));
    let command = match &isolated {
        Some(isolated) => render_isolated_gate_command(reviewer, harness, vars, isolated),
        None => render_gate_command(reviewer, harness, vars),
    };
    let Some(command) = command else {
        return error("Nothing to run for this reviewer.".to_string());
    };
    let dir = logs_dir();
    let log_path = dir.join(format!("{}__{}.log", slug(key), slug(&reviewer.id)));
    let files = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::File::create(&log_path))
        .and_then(|out| out.try_clone().map(|err| (out, err)));
    let (out, err) = match files {
        Ok(pair) => pair,
        Err(e) => return error(format!("Could not open the log file: {e}")),
    };

    // `exec` so the harness replaces the shell: killing the child on abort or
    // timeout then kills the reviewer itself, not a wrapper around it. Its own
    // process group, so the tools it started (a test run, a `git push`) go
    // with it.
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c")
        .arg(format!("exec {command}"))
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        // A reviewer is not a pane: without these it would report hook events
        // for whichever pane raum itself was launched from.
        .env_remove("RAUM_SESSION")
        .env_remove("RAUM_EVENT_SOCK")
        .env("RAUM_REVIEW_GATE", "1")
        // Marks the reflog entries of every git command the reviewer runs
        // (`<marker>: <subject>`); see [`commits_made_by`].
        .env("GIT_REFLOG_ACTION", marker)
        .process_group(0)
        .kill_on_drop(true);
    if isolated.is_some() {
        // An extra layer on top of the sandbox, as for a fix session.
        use crate::commands::doppel::dispatch::{WORKER_SET_ENV, WORKER_UNSET_ENV};
        for name in WORKER_UNSET_ENV {
            cmd.env_remove(name);
        }
        for (name, value) in WORKER_SET_ENV {
            cmd.env(name, value);
        }
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => return error(format!("Could not start the reviewer: {e}")),
    };
    // Declared after `child`, so on an abort it is dropped first: the group
    // dies while its leader is still unreaped and its id cannot be reused.
    let mut group = ReviewerGroup::new(child.id());
    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => {
            group.disarm();
            outcome(status.success(), &read_tail(&log_path))
        }
        Ok(Err(e)) => error(format!("Waiting for the reviewer failed: {e}")),
        Err(_) => {
            drop(group);
            let _ = child.kill().await;
            error(format!(
                "Timed out after {} min.",
                (timeout.as_secs() / 60).max(1)
            ))
        }
    }
}

/// A running reviewer's process group, killed whole when this is dropped:
/// on a timeout, and when the run is aborted (rerun, skip, closed PR, the
/// gate switched off). `kill_on_drop` alone would end only the harness and
/// leave the commands it was running behind, still working in the
/// worktree. Every live group is also listed in [`live_groups`], so the app
/// can kill them all on quit without waiting for a task to be polled.
struct ReviewerGroup(Option<u32>);

impl ReviewerGroup {
    fn new(pid: Option<u32>) -> Self {
        if let Some(pid) = pid {
            live_groups()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(pid);
            // Spawned while the app was already exiting, after
            // [`kill_live_groups`] looked: it would outlive raum.
            if EXITING.load(Ordering::SeqCst) {
                kill_group(pid);
            }
        }
        Self(pid)
    }

    /// The leader was reaped: its id may be reused from here on, so it must
    /// never be signalled again.
    fn disarm(&mut self) {
        if let Some(pid) = self.0.take() {
            live_groups()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&pid);
        }
    }
}

impl Drop for ReviewerGroup {
    fn drop(&mut self) {
        let Some(pid) = self.0 else {
            return;
        };
        kill_group(pid);
        self.disarm();
    }
}

/// Set once the app exits: a reviewer spawned from then on is killed at
/// once.
static EXITING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Process groups of the reviewers running right now.
fn live_groups() -> &'static Mutex<std::collections::HashSet<u32>> {
    static GROUPS: std::sync::OnceLock<Mutex<std::collections::HashSet<u32>>> =
        std::sync::OnceLock::new();
    GROUPS.get_or_init(Mutex::default)
}

fn kill_group(pid: u32) {
    let _ = std::process::Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Kill every live reviewer's process group, synchronously. Their groups
/// stay registered until their own task disarms them, so nothing else
/// signals them later.
fn kill_live_groups() {
    let pids: Vec<u32> = live_groups()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .copied()
        .collect();
    for pid in pids {
        kill_group(pid);
    }
}

/// When the PR was opened, as unix seconds. `jq` does the date arithmetic so
/// raum needs no date parser for one timestamp.
async fn created_at_unix(cwd: &Path, url: &str) -> Option<u64> {
    let out = gh::run(
        cwd,
        &[
            "pr",
            "view",
            url,
            "--json",
            "createdAt",
            "--jq",
            ".createdAt | fromdateiso8601",
        ],
    )
    .await
    .ok()?;
    out.ok.then(|| out.stdout.trim().parse().ok()).flatten()
}

async fn remote_head(cwd: &Path, number: u64) -> Option<String> {
    let number = number.to_string();
    let raw: Option<RawPr> = gh::json(cwd, &["pr", "view", &number, "--json", "headRefOid"])
        .await
        .ok()?;
    raw.map(|pr| pr.head_ref_oid).filter(|sha| !sha.is_empty())
}

/// The branch `origin/HEAD` names — what a pull request targets when
/// `gh pr create` gets no `--base`. `main` when the clone never learnt it.
pub(crate) fn default_branch(path: &str) -> String {
    git_cmd(path)
        .args([
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| {
            let full = String::from_utf8_lossy(&out.stdout).trim().to_string();
            full.split_once('/').map(|(_, branch)| branch.to_string())
        })
        .filter(|branch| !branch.is_empty())
        .unwrap_or_else(|| "main".to_string())
}

/// The app side of [`GATE_REQUESTED_EVENT`]: start the pre-PR run the `gh`
/// wrapper asked for. Fire and forget, like the wrapper itself.
pub(crate) fn on_gate_requested<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    payload: &serde_json::Value,
) {
    let field = |name: &str| {
        payload
            .get(name)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .filter(|v| !v.is_empty())
    };
    let (Some(path), Some(branch), Some(head)) = (field("path"), field("branch"), field("head"))
    else {
        warn!("review_gate: gate request without path, branch or head");
        return;
    };
    let base = field("base");
    let Some(svc) = app
        .try_state::<AppHandleState>()
        .and_then(|state| service_handle(&state))
    else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        svc.request_pre_pr(&path, &branch, &head, base.as_deref())
            .await;
    });
}

/// Absolute path of the repository's shared `.git` directory — where a linked
/// worktree's index and refs live, outside the checkout itself.
/// The posture of a run on `branch` in the checkout at `path`, among
/// `projects` (slug and root): isolated when a fix of doppel's runs on it.
pub(super) fn gate_posture(
    doppel: &crate::commands::doppel::DoppelService,
    projects: &[(String, PathBuf)],
    path: &str,
    branch: &str,
) -> GatePosture {
    match git_common_dir(path) {
        Some(common) if doppel.is_doppel_branch(&common, branch, projects) => GatePosture::Isolated,
        _ => GatePosture::Normal,
    }
}

/// This checkout's own git directory (`worktrees/<name>` for a linked one).
fn own_git_dir(path: &str) -> Option<String> {
    let out = git_cmd(path)
        .args(["rev-parse", "--path-format=absolute", "--git-dir"])
        .output()
        .ok()?;
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !dir.is_empty()).then_some(dir)
}

pub(crate) fn git_common_dir(path: &str) -> Option<String> {
    let out = git_cmd(path)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .ok()?;
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !dir.is_empty()).then_some(dir)
}

fn worktree_head(path: &str) -> Option<String> {
    let out = git_cmd(path).args(["rev-parse", "HEAD"]).output().ok()?;
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !sha.is_empty()).then_some(sha)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate_reviewer(id: &str, role: GateRole, harness: Option<AgentKind>) -> GateReviewer {
        GateReviewer {
            id: id.to_string(),
            label: id.to_string(),
            role,
            harness,
            prompt: String::new(),
            flags: None,
            enabled: true,
        }
    }

    fn run_of(status: ReviewerStatus) -> ReviewerRun {
        ReviewerRun {
            id: "r".into(),
            label: "r".into(),
            harness: None,
            status,
            started_at: None,
            finished_at: None,
            detail: None,
            log_path: String::new(),
        }
    }

    #[test]
    fn a_reviewer_that_cannot_be_isolated_is_skipped_and_none_left_is_an_error() {
        let ship = gate_reviewer("ship", GateRole::Ship, None);
        let review = gate_reviewer("review", GateRole::Review, None);
        let active = [&ship, &review];
        let kinds: Vec<AgentKind> = gate_harnesses().collect();
        let can = |kind: AgentKind, role| can_review_isolated(kind, role);
        let isolatable = kinds
            .iter()
            .copied()
            .find(|k| can(*k, GateRole::Ship) && can(*k, GateRole::Review))
            .expect("some harness reviews isolated");
        let other = kinds
            .iter()
            .copied()
            .find(|k| !can(*k, GateRole::Ship) && !can(*k, GateRole::Review))
            .expect("some harness does not");

        // Normal: everyone runs, as configured.
        assert_eq!(
            reviewer_starts(GatePosture::Normal, &active, &[Some(other), Some(other)]),
            [None, None]
        );
        // Isolated: the one that cannot is skipped, and says why.
        let starts = reviewer_starts(
            GatePosture::Isolated,
            &active,
            &[Some(other), Some(isolatable)],
        );
        assert_eq!(starts[1], None);
        let (status, detail) = starts[0].clone().unwrap();
        assert_eq!(status, ReviewerStatus::Skipped);
        assert!(detail.contains("cannot be kept from pushing"), "{detail}");
        // A skipped reviewer neither passes nor blocks.
        let ran = |s| vec![run_of(ReviewerStatus::Skipped), run_of(s)];
        assert_eq!(rollup(&ran(ReviewerStatus::Passed)), GateStatus::Passed);
        assert_eq!(rollup(&ran(ReviewerStatus::Failed)), GateStatus::Failed);
        assert_eq!(
            rollup(&[run_of(ReviewerStatus::Skipped)]),
            GateStatus::Error
        );
        // None left: every reviewer is an error saying so.
        for harnesses in [[Some(other), Some(other)], [None, None]] {
            let starts = reviewer_starts(GatePosture::Isolated, &active, &harnesses);
            assert!(
                starts
                    .iter()
                    .all(|s| s == &Some((ReviewerStatus::Error, NO_ISOLATED_REVIEWER.to_string()))),
                "{starts:?}"
            );
        }
        assert_eq!(
            NO_ISOLATED_REVIEWER,
            "No reviewer could run without push access."
        );
    }

    /// A repository with a linked worktree on `branch`, and a doppel
    /// service whose project `p` there started a fix on `fix_branch`.
    fn doppel_repo(
        branch: &str,
        fix_branch: &str,
    ) -> (
        tempfile::TempDir,
        crate::commands::doppel::DoppelService,
        Vec<(String, PathBuf)>,
        String,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let git = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .current_dir(cwd)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
        };
        git(&root, &["init", "-q"]);
        git(
            &root,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "i",
            ],
        );
        let wt = dir.path().join("wt");
        git(
            &root,
            &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", branch],
        );
        let doppel = crate::commands::doppel::DoppelService::with_root(&dir.path().join("state"));
        doppel.mutate("p", |ledger, now| {
            ledger.items.push(raum_core::doppel::DoppelItem {
                id: "aa0001".into(),
                title: "x".into(),
                fix_branch: Some(fix_branch.to_string()),
                created_at_ms: now,
                updated_at_ms: now,
                ..raum_core::doppel::DoppelItem::default()
            });
            true
        });
        let projects = vec![("p".to_string(), root)];
        (dir, doppel, projects, wt.to_string_lossy().into_owned())
    }

    #[test]
    fn a_doppel_branch_is_reviewed_isolated_before_and_after_its_pr() {
        // `git` is found on PATH, which another test empties meanwhile.
        let _path = crate::commands::agent::tests::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_dir, doppel, projects, wt) =
            doppel_repo("doppel/x-0001-aa0001", "doppel/x-0001-aa0001");
        // The posture follows the branch and the repository only, so the run
        // before the pull request (number 0) and every run after it agree.
        assert_eq!(
            gate_posture(&doppel, &projects, &wt, "doppel/x-0001-aa0001"),
            GatePosture::Isolated
        );
        // Every run starts in `start`, which asks for the posture: the pre-PR
        // request, a pull request's first review and a re-review after a
        // push.
        let source = include_str!("review_gate.rs");
        let ask = ["self.posture_for(", "path, &pr.head_ref_name)"].concat();
        assert_eq!(source.matches(ask.as_str()).count(), 1);
        let starts = ["self.start(", "key"].concat();
        assert!(source.matches(starts.as_str()).count() >= 2);
        // The record keeps it; older records read as normal.
        let json = r#"{"key":"k","number":0,"path":"/w","status":"passed","headSha":"a","reviewedSha":null,"startedAt":0,"finishedAt":1,"reviewers":[]}"#;
        let old: ReviewGate = serde_json::from_str(json).unwrap();
        assert_eq!(old.posture, GatePosture::Normal);
        let isolated = ReviewGate {
            posture: GatePosture::Isolated,
            ..old
        };
        let back: ReviewGate =
            serde_json::from_str(&serde_json::to_string(&isolated).unwrap()).unwrap();
        assert_eq!(back.posture, GatePosture::Isolated);
    }

    #[test]
    fn other_branches_keep_the_normal_posture() {
        // `git` is found on PATH, which another test empties meanwhile.
        let _path = crate::commands::agent::tests::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_dir, doppel, projects, wt) = doppel_repo("feat/mine", "doppel/x-0001-aa0001");
        assert_eq!(
            gate_posture(&doppel, &projects, &wt, "feat/mine"),
            GatePosture::Normal
        );
        assert_eq!(
            gate_posture(&doppel, &projects, &wt, ""),
            GatePosture::Normal
        );
        // The same branch name in another repository is not doppel's.
        let (_other_dir, _, other_projects, _) = doppel_repo("b", "b");
        assert_eq!(
            gate_posture(&doppel, &other_projects, &wt, "doppel/x-0001-aa0001"),
            GatePosture::Normal
        );
        // Without a doppel project at all.
        assert_eq!(
            gate_posture(&doppel, &[], &wt, "doppel/x-0001-aa0001"),
            GatePosture::Normal
        );
    }

    #[tokio::test]
    async fn dependabot_checkout_uses_the_polled_head_and_leaves_the_root_alone() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        checkout_git(root, &["init", "-b", "main"]).await.unwrap();
        for message in ["base", "dependency bump"] {
            checkout_git(
                root,
                &[
                    "-c",
                    "user.name=Review Test",
                    "-c",
                    "user.email=review@example.test",
                    "commit",
                    "--allow-empty",
                    "--no-gpg-sign",
                    "-m",
                    message,
                ],
            )
            .await
            .unwrap();
        }
        let head = checkout_git(root, &["rev-parse", "HEAD"]).await.unwrap();
        checkout_git(root, &["update-ref", "refs/pull/42/head", &head])
            .await
            .unwrap();
        checkout_git(root, &["reset", "--hard", "HEAD^"])
            .await
            .unwrap();
        let base = checkout_git(root, &["rev-parse", "HEAD"]).await.unwrap();
        let mut pr = RawPr {
            number: 42,
            base_ref_name: "main".into(),
            head_ref_name: "dependabot/test".into(),
            head_ref_oid: head.clone(),
            ..RawPr::default()
        }
        .into_pull_request();
        let url = root.to_str().unwrap();
        let checkout = checkout_pr_head(root, url, &pr).await.unwrap();
        assert_eq!(worktree_head(checkout.path().to_str().unwrap()), Some(head));
        assert_eq!(
            checkout_git(checkout.path(), &["rev-parse", "origin/main"])
                .await
                .unwrap(),
            base
        );
        assert_eq!(worktree_head(url).as_deref(), Some(base.as_str()));
        assert_eq!(
            checkout_git(root, &["branch", "--list", "dependabot/test"])
                .await
                .unwrap(),
            ""
        );
        pr.head_ref_oid = base;
        assert!(checkout_pr_head(root, url, &pr).await.is_err());
    }

    /// The shipping reviewer's commits are told from anyone else's in the
    /// shared worktree by the reflog marker only its git commands carry.
    #[tokio::test]
    async fn only_the_reviewers_own_commits_are_vouched_for() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        let path = root.to_str().unwrap();
        checkout_git(root, &["init", "-b", "main"]).await.unwrap();
        let commit = |message: &str, action: Option<&str>| {
            let mut cmd = git_cmd(path);
            cmd.args([
                "-c",
                "user.name=Review Test",
                "-c",
                "user.email=review@example.test",
                "commit",
                "--allow-empty",
                "--no-gpg-sign",
                "-m",
                message,
            ]);
            cmd.env_remove("GIT_REFLOG_ACTION");
            if let Some(action) = action {
                cmd.env("GIT_REFLOG_ACTION", action);
            }
            assert!(cmd.output().unwrap().status.success());
            worktree_head(path).unwrap()
        };
        let marker = "raum-gate-0123456789abcdef";
        let base = commit("base", None);
        let fix = commit("fix", Some(marker));
        let fix2 = commit("fix 2", Some(marker));
        assert!(commits_made_by(path, &base, &fix2, marker));
        assert!(commits_made_by(path, &fix, &fix, marker));
        // Someone else committed in the same worktree meanwhile.
        let theirs = commit("theirs", None);
        let fix3 = commit("fix 3", Some(marker));
        assert!(!commits_made_by(path, &base, &fix3, marker));
        assert!(!commits_made_by(path, &fix2, &theirs, marker));
        // Another run's marker proves nothing for this one.
        assert!(!commits_made_by(
            path,
            &base,
            &fix2,
            "raum-gate-ffffffffffffffff"
        ));
        // Moved backwards or sideways: nothing new, nothing proven.
        assert!(!commits_made_by(path, &fix3, &base, marker));
    }

    fn alive(pid: &str) -> bool {
        std::process::Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// An aborted or timed-out reviewer must not leave the commands it was
    /// running behind in the worktree.
    #[tokio::test]
    async fn dropping_a_reviewer_kills_the_tools_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("tool.pid");
        let child = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(format!(
                "sleep 60 & echo $! > '{}'; exec sleep 60",
                pid_file.display()
            ))
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let group = ReviewerGroup::new(child.id());
        let mut tool = String::new();
        for _ in 0..100 {
            tool = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if !tool.trim().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let tool = tool.trim().to_string();
        assert!(alive(&tool), "the tool runs before the abort");
        drop(group);
        drop(child);
        let mut gone = false;
        for _ in 0..100 {
            if !alive(&tool) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(gone, "the reviewer's tool outlived it");

        // Quitting kills every live group at once, without a task drop.
        let (child, tool) = spawn_with_tool(dir.path()).await;
        let mut group = ReviewerGroup::new(child.id());
        assert!(alive(&tool));
        kill_live_groups();
        assert!(
            wait_dead(&tool).await,
            "quit left the reviewer's tool running"
        );
        group.disarm();
        drop(child);
    }

    async fn spawn_with_tool(dir: &Path) -> (tokio::process::Child, String) {
        let pid_file = dir.join("tool2.pid");
        let child = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(format!(
                "sleep 60 & echo $! > '{}'; exec sleep 60",
                pid_file.display()
            ))
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut tool = String::new();
        for _ in 0..100 {
            tool = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if !tool.trim().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (child, tool.trim().to_string())
    }

    async fn wait_dead(pid: &str) -> bool {
        for _ in 0..100 {
            if !alive(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }
}

/* ---------- commands ---------- */

pub(crate) fn service_handle(state: &AppHandleState) -> Option<ReviewGateService> {
    state
        .review_gate
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

/// Every gate record plus whether the gate is active at all.
#[tauri::command]
pub fn review_gate_list(state: tauri::State<'_, AppHandleState>) -> Result<GateSnapshot, String> {
    Ok(service_handle(&state).map_or(
        GateSnapshot {
            active: false,
            rerun_on_push: false,
            gates: Vec::new(),
        },
        |svc| svc.snapshot(),
    ))
}

/// Review the PR on `path` again, from scratch.
#[tauri::command]
pub async fn review_gate_rerun(
    state: tauri::State<'_, AppHandleState>,
    path: String,
) -> Result<(), String> {
    let svc = service_handle(&state).ok_or("The review gate is unavailable.")?;
    svc.rerun(&path).await
}

/// Let the PR on `path` merge without a passing review. The user's call, and
/// only for the head it is made on.
#[tauri::command]
pub async fn review_gate_skip(
    state: tauri::State<'_, AppHandleState>,
    path: String,
) -> Result<(), String> {
    let svc = service_handle(&state).ok_or("The review gate is unavailable.")?;
    svc.skip(&path).await
}

/// Tail of one reviewer's transcript — also while it is still running.
/// `number` picks the pull request when the worktree has records of several.
#[tauri::command(async)]
pub fn review_gate_log(
    state: tauri::State<'_, AppHandleState>,
    path: String,
    reviewer_id: String,
    number: Option<u64>,
) -> Result<String, String> {
    let svc = service_handle(&state).ok_or("The review gate is unavailable.")?;
    let gate = svc
        .record_for_path(&path, number)
        .ok_or("No review gate run for this worktree.")?;
    let run = gate
        .reviewers
        .iter()
        .find(|r| r.id == reviewer_id)
        .ok_or("Unknown reviewer.")?;
    Ok(read_tail(Path::new(&run.log_path)))
}
