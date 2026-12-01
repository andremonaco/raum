//! Pull-request review gate: the one step every pull request passes through
//! before raum lets it merge.
//!
//! The PR poll service already knows the moment a worktree's branch gets a
//! pull request. It hands every open PR it sees to [`ReviewGateService::observe`],
//! and this module decides what that means:
//!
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
//! "Mergeable only afterwards" is enforced in three places that all read the
//! same record: the merge button, [`super::merge::github_pr_merge`] (see
//! [`ReviewGateService::merge_blocker`]) and — when `publish_status` is on — a
//! `raum/review-gate` commit status on GitHub, which agents see in
//! `gh pr checks` and which a branch protection rule can require.
//!
//! The gate exists only where the GitHub integration does: it is fed by the
//! PR service, which never runs for a worktree `gh` cannot talk to.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use raum_core::AgentKind;
use raum_core::config::{GateReviewer, REVIEW_GATE_STATUS_CONTEXT, ReviewGateConfig};
use raum_core::review::gate::{
    GATE_HARNESSES, GatePromptVars, GateVerdict, parse_verdict, render_gate_command,
    resolve_harnesses,
};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};
use tracing::{info, warn};

use super::gh;
use super::types::{PrTransitionKind, PrTransitionPayload, PullRequest, RawPr};
use crate::git::git_cmd;
use crate::state::AppHandleState;

/// How much of a reviewer's log is read back: enough for the verdict line and
/// for the tail the UI shows, without loading a runaway transcript.
const LOG_TAIL_BYTES: u64 = 64 * 1024;

/// GitHub caps a commit status description at 140 characters.
const STATUS_DESCRIPTION_MAX: usize = 140;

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
    /// `host/owner/repo#number`.
    pub key: String,
    pub number: u64,
    /// Worktree the reviewers run in.
    pub path: String,
    pub status: GateStatus,
    /// PR head when the run started.
    pub head_sha: String,
    /// Worktree `HEAD` when the run finished — differs from `head_sha` when a
    /// reviewer committed fixes.
    pub reviewed_sha: Option<String>,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub reviewers: Vec<ReviewerRun>,
}

/// `github-review-gate-changed`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GateChangedPayload {
    pub path: String,
    pub gate: Option<ReviewGate>,
}

/// Everything the frontend needs to seed its store.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GateSnapshot {
    /// The gate is switched on and has at least one reviewer to run.
    pub active: bool,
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

/// Fold the reviewers' results into the run's status. Anything unanswered
/// counts as an error, never as a pass.
pub(super) fn rollup(reviewers: &[ReviewerRun]) -> GateStatus {
    if reviewers.iter().any(|r| r.status == ReviewerStatus::Error) {
        GateStatus::Error
    } else if reviewers.iter().any(|r| r.status == ReviewerStatus::Failed) {
        GateStatus::Failed
    } else if reviewers.iter().all(|r| r.status == ReviewerStatus::Passed) {
        GateStatus::Passed
    } else {
        GateStatus::Error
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

/// The sentence shown next to the status on GitHub and in a refused merge.
pub(super) fn describe(gate: &ReviewGate) -> String {
    let names = |status: ReviewerStatus| {
        gate.reviewers
            .iter()
            .filter(|r| r.status == status)
            .map(|r| r.label.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let text = match gate.status {
        GateStatus::Running => "Review gate is running".to_string(),
        GateStatus::Passed => format!("Passed: {}", names(ReviewerStatus::Passed)),
        GateStatus::Failed => format!("Changes needed: {}", names(ReviewerStatus::Failed)),
        GateStatus::Error => format!("Did not finish: {}", names(ReviewerStatus::Error)),
        GateStatus::Overridden => "Skipped by the user in raum".to_string(),
        GateStatus::Exempt => "Opened before the review gate was enabled".to_string(),
    };
    text.chars().take(STATUS_DESCRIPTION_MAX).collect()
}

fn gate_key(remote: &gh::Remote, number: u64) -> String {
    format!("{}/{}/{}#{number}", remote.host, remote.owner, remote.repo)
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
            .filter(|g| g.status != GateStatus::Running)
            .map(|g| (g.key.clone(), g))
            .collect(),
        Err(e) => {
            warn!(path = %path.display(), error = %e, "review_gate: unreadable state, starting empty");
            HashMap::new()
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
    /// Live runs by gate key. Aborting the task drops the reviewer's child
    /// process, which is spawned `kill_on_drop`.
    tasks: Mutex<HashMap<String, tauri::async_runtime::JoinHandle<()>>>,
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
    path: String,
    pr: PullRequest,
    cfg: ReviewGateConfig,
    /// One per active reviewer, in order; decided once, when the run starts.
    harnesses: Vec<Option<AgentKind>>,
}

/// The agent harnesses on this machine, in the gate's order of preference.
fn installed_harnesses() -> Vec<AgentKind> {
    GATE_HARNESSES
        .into_iter()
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
        Self {
            inner: Arc::new(Inner {
                app,
                records: Mutex::new(load_records(&records_file())),
                tasks: Mutex::new(HashMap::new()),
            }),
        }
    }

    fn config(&self) -> ReviewGateConfig {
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

    fn record(&self, key: &str) -> Option<ReviewGate> {
        self.inner.records.lock().ok()?.get(key).cloned()
    }

    fn record_for_path(&self, path: &str) -> Option<ReviewGate> {
        let records = self.inner.records.lock().ok()?;
        records.values().find(|g| g.path == path).cloned()
    }

    /// Store `gate`, persist the whole set and tell the frontend.
    fn put(&self, gate: ReviewGate) {
        let payload = GateChangedPayload {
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
            && let Some(task) = tasks.remove(key)
        {
            task.abort();
        }
    }

    /// Drop a record (PR merged or closed) and anything still running for it.
    fn forget(&self, key: &str) {
        self.abort(key);
        let mut path = None;
        self.mutate(|records| path = records.remove(key).map(|g| g.path));
        if let Some(path) = path {
            self.emit(GateChangedPayload { path, gate: None });
        }
    }

    /// The PR service's sighting of `pr` on the worktree at `path`.
    pub(super) async fn observe(&self, path: &str, remote: &gh::Remote, pr: &PullRequest) {
        let cfg = self.config();
        let key = gate_key(remote, pr.number);
        let mut record = self.record(&key);
        // The branch moved to another worktree: runs and lookups follow it.
        if let Some(rec) = record.as_mut()
            && rec.path != path
            && rec.status != GateStatus::Running
        {
            let old = std::mem::replace(&mut rec.path, path.to_string());
            self.emit(GateChangedPayload {
                path: old,
                gate: None,
            });
            self.put(rec.clone());
        }
        match decide(&cfg, record.as_ref(), pr) {
            Decision::Nothing => {}
            Decision::Forget => self.forget(&key),
            Decision::Start => self.start(key, path, pr, cfg),
            Decision::FirstSight => {
                let Some(created) = created_at_unix(path, pr.number).await else {
                    // Could not tell how old the PR is; the next tick asks again.
                    return;
                };
                if cfg.enabled_at_unix.is_some_and(|since| created < since) {
                    self.put(ReviewGate {
                        key,
                        number: pr.number,
                        path: path.to_string(),
                        status: GateStatus::Exempt,
                        head_sha: pr.head_ref_oid.clone(),
                        reviewed_sha: None,
                        started_at: now_ms(),
                        finished_at: None,
                        reviewers: Vec::new(),
                    });
                } else {
                    self.start(key, path, pr, cfg);
                }
            }
        }
    }

    /// Begin a run, replacing any run already in flight for the same PR.
    fn start(&self, key: String, path: &str, pr: &PullRequest, cfg: ReviewGateConfig) {
        self.abort(&key);
        let active: Vec<&GateReviewer> = cfg.active_reviewers().collect();
        let harnesses = resolve_harnesses(&active, &installed_harnesses());
        let reviewers = active
            .iter()
            .zip(&harnesses)
            .map(|(r, harness)| ReviewerRun {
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
                status: ReviewerStatus::Queued,
                started_at: None,
                finished_at: None,
                detail: None,
                log_path: logs_dir()
                    .join(format!("{}__{}.log", slug(&key), slug(&r.id)))
                    .to_string_lossy()
                    .into_owned(),
            })
            .collect();
        self.put(ReviewGate {
            key: key.clone(),
            number: pr.number,
            path: path.to_string(),
            status: GateStatus::Running,
            head_sha: pr.head_ref_oid.clone(),
            reviewed_sha: None,
            started_at: now_ms(),
            finished_at: None,
            reviewers,
        });
        info!(key = %key, path = %path, "review_gate: run started");

        let plan = RunPlan {
            key: key.clone(),
            path: path.to_string(),
            pr: pr.clone(),
            cfg,
            harnesses,
        };
        let svc = self.clone();
        let task = tauri::async_runtime::spawn(async move { svc.run(plan).await });
        if let Ok(mut tasks) = self.inner.tasks.lock() {
            tasks.insert(key, task);
        }
    }

    /// One whole run: every reviewer in order, then the verdict.
    async fn run(&self, plan: RunPlan) {
        let RunPlan {
            key,
            path,
            pr,
            cfg,
            harnesses,
        } = plan;
        let cwd = Path::new(&path);
        if cfg.publish_status {
            publish_status(cwd, &pr.head_ref_oid, "pending", "Review gate is running").await;
        }
        let git_dir = git_common_dir(&path).unwrap_or_default();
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
        for (reviewer, harness) in cfg.active_reviewers().zip(harnesses) {
            self.update_reviewer(&key, &reviewer.id, |r| {
                r.status = ReviewerStatus::Running;
                r.started_at = Some(now_ms());
            });
            let (status, detail) = match harness {
                Some(kind) => run_reviewer(cwd, reviewer, kind, &vars, &key, timeout).await,
                None => (
                    ReviewerStatus::Error,
                    Some("No agent harness is installed to run this reviewer.".to_string()),
                ),
            };
            self.update_reviewer(&key, &reviewer.id, |r| {
                r.status = status;
                r.detail = detail;
                r.finished_at = Some(now_ms());
            });
        }

        let Some(mut gate) = self.record(&key) else {
            return;
        };
        gate.status = rollup(&gate.reviewers);
        gate.reviewed_sha = worktree_head(&path);
        gate.finished_at = Some(now_ms());
        self.put(gate.clone());
        info!(key = %key, status = ?gate.status, "review_gate: run finished");

        if cfg.publish_status {
            // The status belongs on the commit that was reviewed. That is the
            // reviewer's own fix when it pushed one, otherwise the head the
            // run started from — never a commit pushed by someone else since.
            let remote_head = remote_head(cwd, pr.number).await;
            let sha = match (&gate.reviewed_sha, &remote_head) {
                (Some(reviewed), Some(head)) if reviewed == head => reviewed.clone(),
                _ => gate.head_sha.clone(),
            };
            let state = match gate.status {
                GateStatus::Passed => "success",
                GateStatus::Failed => "failure",
                _ => "error",
            };
            publish_status(cwd, &sha, state, &describe(&gate)).await;
        }
        self.announce(&path, &pr, gate.status);
        if let Ok(mut tasks) = self.inner.tasks.lock() {
            tasks.remove(&key);
        }
    }

    fn update_reviewer(&self, key: &str, id: &str, change: impl FnOnce(&mut ReviewerRun)) {
        let Some(mut gate) = self.record(key) else {
            return;
        };
        if let Some(run) = gate.reviewers.iter_mut().find(|r| r.id == id) {
            change(run);
            self.put(gate);
        }
    }

    /// Route the verdict through the notification centre and nudge the PR
    /// chip, whose checks just changed if a status was published.
    fn announce(&self, path: &str, pr: &PullRequest, status: GateStatus) {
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

    /// Why the PR on `path` may not merge yet, or `None` when the gate has no
    /// objection (passed, overridden, exempt, or switched off).
    pub(super) fn merge_blocker(&self, path: &str) -> Option<String> {
        if !self.config().is_active() {
            return None;
        }
        match self.record_for_path(path) {
            None => Some("The review gate has not run for this pull request yet.".to_string()),
            Some(gate) if gate.status.blocks_merge() => Some(format!(
                "The review gate has not passed. {}.",
                describe(&gate)
            )),
            Some(_) => None,
        }
    }

    pub(super) fn snapshot(&self) -> GateSnapshot {
        let active = self.config().is_active();
        let gates = if active {
            self.inner
                .records
                .lock()
                .map(|r| r.values().cloned().collect())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        GateSnapshot { active, gates }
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
        self.start(key, path, &pr, cfg);
        Ok(())
    }

    async fn skip(&self, path: &str) -> Result<(), String> {
        let cfg = self.config();
        let (key, pr) = self.current_pr(path).await?;
        self.abort(&key);
        let mut gate = self.record(&key).unwrap_or(ReviewGate {
            key,
            number: pr.number,
            path: path.to_string(),
            status: GateStatus::Overridden,
            head_sha: pr.head_ref_oid.clone(),
            reviewed_sha: None,
            started_at: now_ms(),
            finished_at: None,
            reviewers: Vec::new(),
        });
        gate.status = GateStatus::Overridden;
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
        let description = describe(&gate);
        self.put(gate);
        info!(path = %path, "review_gate: skipped by the user");
        if cfg.publish_status {
            publish_status(Path::new(path), &pr.head_ref_oid, "success", &description).await;
            self.refresh_pr(path);
        }
        Ok(())
    }
}

/* ---------- processes ---------- */

/// Run one reviewer to completion and classify how it ended.
async fn run_reviewer(
    cwd: &Path,
    reviewer: &GateReviewer,
    harness: AgentKind,
    vars: &GatePromptVars<'_>,
    key: &str,
    timeout: Duration,
) -> (ReviewerStatus, Option<String>) {
    let error = |msg: String| (ReviewerStatus::Error, Some(msg));
    let Some(command) = render_gate_command(reviewer, harness, vars) else {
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
    // timeout then kills the reviewer itself, not a wrapper around it.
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
        .kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => return error(format!("Could not start the reviewer: {e}")),
    };
    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => outcome(status.success(), &read_tail(&log_path)),
        Ok(Err(e)) => error(format!("Waiting for the reviewer failed: {e}")),
        Err(_) => {
            let _ = child.kill().await;
            error(format!(
                "Timed out after {} min.",
                (timeout.as_secs() / 60).max(1)
            ))
        }
    }
}

/// Post the `raum/review-gate` commit status. Best-effort: a token without
/// the `repo:status` scope must not fail the run, only go unreported.
async fn publish_status(cwd: &Path, sha: &str, state: &str, description: &str) {
    if sha.is_empty() {
        return;
    }
    let endpoint = format!("repos/{{owner}}/{{repo}}/statuses/{sha}");
    let state_arg = format!("state={state}");
    let context = format!("context={REVIEW_GATE_STATUS_CONTEXT}");
    let description = format!("description={description}");
    let args = [
        "api",
        "-X",
        "POST",
        endpoint.as_str(),
        "-f",
        state_arg.as_str(),
        "-f",
        context.as_str(),
        "-f",
        description.as_str(),
    ];
    match gh::run(cwd, &args).await {
        Ok(out) if out.ok => {}
        Ok(out) => warn!(error = %out.stderr, "review_gate: publishing the commit status failed"),
        Err(e) => warn!(error = %e, "review_gate: publishing the commit status failed"),
    }
}

/// When the PR was opened, as unix seconds. `jq` does the date arithmetic so
/// raum needs no date parser for one timestamp.
async fn created_at_unix(path: &str, number: u64) -> Option<u64> {
    let number = number.to_string();
    let out = gh::run(
        Path::new(path),
        &[
            "pr",
            "view",
            &number,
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

/// Absolute path of the repository's shared `.git` directory — where a linked
/// worktree's index and refs live, outside the checkout itself.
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
#[tauri::command(async)]
pub fn review_gate_log(
    state: tauri::State<'_, AppHandleState>,
    path: String,
    reviewer_id: String,
) -> Result<String, String> {
    let svc = service_handle(&state).ok_or("The review gate is unavailable.")?;
    let gate = svc
        .record_for_path(&path)
        .ok_or("No review gate run for this worktree.")?;
    let run = gate
        .reviewers
        .iter()
        .find(|r| r.id == reviewer_id)
        .ok_or("Unknown reviewer.")?;
    Ok(read_tail(Path::new(&run.log_path)))
}
