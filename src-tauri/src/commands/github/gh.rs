//! Subprocess wrapper around the `gh` CLI, the two cheap preflights that
//! decide whether raum is allowed to spawn it at all, and the process
//! discipline every caller shares.
//!
//! raum never talks to GitHub itself. `docs/privacy.md` promises exactly one
//! outbound call from the app (the updater) and
//! `crates/raum-core/tests/no_outbound_network.rs` enforces it, so every
//! request here is originated by a third-party binary the user installed and
//! authenticated themselves. That is the same deal harness binaries get.
//!
//! Every invocation runs with `current_dir` set to the worktree or repo path —
//! `gh` derives owner/repo and the current branch from the cwd — with the
//! interactive prompts and the update notifier switched off, and under a 20 s
//! timeout. `kill_on_drop` means a timed-out call's process dies with the
//! future instead of lingering. At most [`GH_CONCURRENCY`] `gh` processes run
//! at once, whoever asks: a focus gain across a dozen worktrees queues instead
//! of forking a dozen.
//!
//! Two preflights gate the whole feature:
//!
//! * [`status`] — is `gh` installed, and which hosts is it logged into? One
//!   probe answers every concurrent caller. A positive answer is kept until a
//!   real call fails with an authentication error, or until the user asks
//!   again: [`github_status`] (launch, window focus, the settings Re-check)
//!   re-probes an answer older than [`STATUS_RECHECK_FLOOR`]. A negative
//!   answer is re-probed after [`NEGATIVE_STATUS_TTL`], so a `gh auth login`
//!   run in a pane lights the feature up without a restart. Whenever the
//!   answer changes, [`auth_changes`] wakes the pollers to resolve again.
//! * [`resolve`] — what host/owner/repo does this path's `origin` remote point
//!   at, and is that host one of the logged-in ones? Answered from
//!   `git remote get-url origin` alone, so a path on an unauthenticated host
//!   (or no remote at all) never spawns `gh`.
//!
//! A failed call is classified ([`classify_failure`]). An authentication
//! failure drops the cached status. A rate limit — primary or secondary —
//! pauses every poller at once ([`paused_for`]): for [`RATE_LIMIT_PAUSE`], or
//! until GitHub's reset time when `gh api rate_limit` shows the hourly quota
//! is spent.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use tokio::sync::{Semaphore, watch};
use tracing::{debug, info, warn};

use super::types::GhStatus;
use crate::git::git_cmd;

/// Hard ceiling for any single `gh` call. A hung call must not pin a poll task
/// forever — the next tick will try again.
const GH_TIMEOUT: Duration = Duration::from_secs(20);

/// How many `gh` processes may run at the same time, across every caller.
const GH_CONCURRENCY: usize = 4;

/// The explicit status check ([`github_status`]) re-probes an answer older
/// than this. Window focus calls it, so a login done in a pane shows up on the
/// next focus without probing on every quick window switch.
const STATUS_RECHECK_FLOOR: Duration = Duration::from_secs(30);

/// How long the poll path trusts "gh missing" or "logged into no host". Such a
/// probe makes no network call, so it can be short: a `gh auth login` is
/// noticed by the next poll that asks after this.
const NEGATIVE_STATUS_TTL: Duration = Duration::from_secs(10);

/// Every poller holds off this long after a rate-limit failure when GitHub's
/// reset time is unknown (secondary limits; a primary limit whose quota
/// `gh api rate_limit` does not show as spent).
pub(super) const RATE_LIMIT_PAUSE: Duration = Duration::from_secs(300);

/// Longest pause until a primary-limit reset. GitHub's window is one hour.
const RATE_LIMIT_PAUSE_MAX: Duration = Duration::from_secs(3600);

/// Added to a reset time read from GitHub: its clock is not ours.
const RATE_LIMIT_SLACK: Duration = Duration::from_secs(5);

/// gh's stdout/stderr plus whether it exited zero.
#[derive(Debug, Clone)]
pub(crate) struct GhOut {
    pub stdout: String,
    pub stderr: String,
    pub ok: bool,
}

/// Resolved `gh` path. Only *successful* resolutions are cached: a user who
/// installs gh while raum is running gets picked up on the next probe, while
/// the steady state costs no PATH walk.
fn gh_binary() -> Option<PathBuf> {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    if let Some(p) = PATH.get() {
        return Some(p.clone());
    }
    let resolved = which::which("gh").ok()?;
    let _ = PATH.set(resolved.clone());
    Some(resolved)
}

/// The global `gh` process gate.
fn slots() -> &'static Semaphore {
    static SLOTS: OnceLock<Semaphore> = OnceLock::new();
    SLOTS.get_or_init(|| Semaphore::new(GH_CONCURRENCY))
}

/// Spawn `gh <args>` in `cwd` once a process slot is free. No side effects on
/// the shared status or pause state — see [`run`] for that.
async fn exec(cwd: &Path, args: &[&str]) -> Result<GhOut, String> {
    let (mut cmd, _slot) = prepare(cwd, args).await?;
    output(&mut cmd, args).await
}

async fn prepare(
    cwd: &Path,
    args: &[&str],
) -> Result<
    (
        tokio::process::Command,
        tokio::sync::SemaphorePermit<'static>,
    ),
    String,
> {
    let bin = gh_binary().ok_or_else(|| "gh not found on PATH".to_string())?;
    let slot = slots()
        .acquire()
        .await
        .map_err(|e| format!("gh process gate: {e}"))?;
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .current_dir(cwd)
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .kill_on_drop(true);
    Ok((cmd, slot))
}

async fn output(cmd: &mut tokio::process::Command, args: &[&str]) -> Result<GhOut, String> {
    let out = match tokio::time::timeout(GH_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(format!("gh {}: {e}", args.join(" "))),
        Err(_) => {
            return Err(format!(
                "gh {} timed out after {}s",
                args.join(" "),
                GH_TIMEOUT.as_secs()
            ));
        }
    };
    Ok(GhOut {
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ok: out.status.success(),
    })
}

/// Run `gh <args>` in `cwd`. `Err` means the call never produced an exit
/// status (missing binary, spawn failure, timeout); a non-zero exit comes back
/// as `Ok` with `ok == false` so callers can inspect stderr. A failure that
/// says the token is bad or the rate limit is hit updates the shared state
/// every poller reads.
pub(crate) async fn run(cwd: &Path, args: &[&str]) -> Result<GhOut, String> {
    Ok(record_failure(cwd, exec(cwd, args).await?))
}

/// Run a side effect only if it is still authorized once a process slot is
/// available. A revoked request never spawns a child.
pub(super) async fn run_if(
    cwd: &Path,
    args: &[&str],
    allowed: impl FnOnce() -> Result<bool, String>,
) -> Result<Option<GhOut>, String> {
    let (mut cmd, _slot) = prepare(cwd, args).await?;
    if !allowed()? {
        return Ok(None);
    }
    Ok(Some(record_failure(cwd, output(&mut cmd, args).await?)))
}

fn record_failure(cwd: &Path, out: GhOut) -> GhOut {
    if !out.ok {
        note_failure(cwd, classify_failure(&out.stderr));
    }
    out
}

/// True for the one non-zero exit that is not an error: `gh pr view` on a
/// branch that has no pull request.
pub(super) fn is_no_pr(out: &GhOut) -> bool {
    !out.ok && out.stderr.to_lowercase().contains("no pull requests found")
}

/// Run `gh <args>` and decode its JSON. `Ok(None)` is the "no pull requests
/// found" case — the normal state of a branch nobody has opened a PR for, not
/// a failure.
pub(super) async fn json<T: DeserializeOwned>(
    cwd: &Path,
    args: &[&str],
) -> Result<Option<T>, String> {
    let out = run(cwd, args).await?;
    if is_no_pr(&out) {
        return Ok(None);
    }
    if !out.ok {
        return Err(if out.stderr.is_empty() {
            format!("gh {} failed", args.join(" "))
        } else {
            out.stderr
        });
    }
    serde_json::from_str(&out.stdout)
        .map(Some)
        .map_err(|e| format!("gh {}: bad JSON: {e}", args.join(" ")))
}

/* ---------- failure classification + the global pause ---------- */

/// What a failed `gh` call's stderr says went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GhFailure {
    /// The token is missing, expired or revoked.
    Auth,
    /// GitHub's hourly quota (or a 429 that does not say which limit).
    RateLimit,
    /// A secondary ("abuse") limit: too much too fast, no reset time.
    SecondaryRateLimit,
    Other,
}

/// Classify a failed call from its stderr. Stdout is deliberately ignored: a
/// failed `gh api graphql` prints the partial response there, and a pull
/// request titled "fix rate limit" must not pause anything.
///
/// A bare HTTP 403 is not a rate limit — it is also what a token without the
/// deployments scope gets — so only 403s that say "rate limit" count.
pub(super) fn classify_failure(stderr: &str) -> GhFailure {
    let text = stderr.to_ascii_lowercase();
    if text.contains("secondary rate limit") || text.contains("abuse detection") {
        GhFailure::SecondaryRateLimit
    } else if text.contains("rate limit") || text.contains("http 429") {
        GhFailure::RateLimit
    } else if text.contains("http 401")
        || text.contains("bad credentials")
        || text.contains("gh auth login")
    {
        GhFailure::Auth
    } else {
        GhFailure::Other
    }
}

fn note_failure(cwd: &Path, kind: GhFailure) {
    match kind {
        GhFailure::Auth => {
            debug!("github: gh reported an authentication failure; status re-probes");
            invalidate_status();
        }
        GhFailure::RateLimit => {
            if hold_off(RATE_LIMIT_PAUSE) {
                warn!(
                    secs = RATE_LIMIT_PAUSE.as_secs(),
                    "github: rate limited; every poller pauses"
                );
                // The fixed pause holds while the real reset time is looked up.
                let cwd = cwd.to_path_buf();
                tauri::async_runtime::spawn(async move { hold_off_until_reset(&cwd).await });
            }
        }
        GhFailure::SecondaryRateLimit => {
            if hold_off(RATE_LIMIT_PAUSE) {
                warn!(
                    secs = RATE_LIMIT_PAUSE.as_secs(),
                    "github: secondary rate limit; every poller pauses"
                );
            }
        }
        GhFailure::Other => {}
    }
}

fn pause_cell() -> &'static Mutex<Option<Instant>> {
    static PAUSE: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    PAUSE.get_or_init(|| Mutex::new(None))
}

/// How long every poller should still hold off, or `None` when calling is
/// fine. User-initiated calls (merge, search, the gate) ignore it: they fail
/// with gh's own message instead of waiting silently.
pub(super) fn paused_for() -> Option<Duration> {
    let until = (*pause_cell().lock().ok()?)?;
    until
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
}

/// Hold every poller off for at least `d` (an existing longer pause stands).
/// True when no pause was in force before.
fn hold_off(d: Duration) -> bool {
    let Ok(mut cell) = pause_cell().lock() else {
        return false;
    };
    let now = Instant::now();
    let was_paused = cell.is_some_and(|until| until > now);
    let until = now + d;
    if cell.is_none_or(|current| current < until) {
        *cell = Some(until);
    }
    !was_paused
}

/// Ask GitHub when the quota resets — `gh api rate_limit` does not count
/// against it — and extend the pause to then.
async fn hold_off_until_reset(cwd: &Path) {
    let Ok(out) = exec(cwd, &["api", "rate_limit"]).await else {
        return;
    };
    if !out.ok {
        return;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Some(wait) = rate_limit_wait(&out.stdout, now) {
        hold_off(wait);
        warn!(
            secs = wait.as_secs(),
            "github: hourly quota spent; polling resumes at GitHub's reset"
        );
    }
}

#[derive(Deserialize, Debug, Default)]
#[serde(default)]
struct RateLimits {
    resources: RateResources,
}

#[derive(Deserialize, Debug, Default)]
#[serde(default)]
struct RateResources {
    core: Option<RateWindow>,
    graphql: Option<RateWindow>,
}

#[derive(Deserialize, Debug, Default, Clone, Copy)]
#[serde(default)]
struct RateWindow {
    remaining: Option<u64>,
    /// Unix seconds.
    reset: u64,
}

/// From `gh api rate_limit`: how long until the latest reset among the quotas
/// raum uses (REST `core`, `graphql`) that are spent, plus a little slack,
/// capped at an hour. `None` when neither is spent (the limit that hit was a
/// secondary one) or the output does not parse.
pub(super) fn rate_limit_wait(raw: &str, now_unix: u64) -> Option<Duration> {
    let limits: RateLimits = serde_json::from_str(raw).ok()?;
    let reset = [limits.resources.core, limits.resources.graphql]
        .into_iter()
        .flatten()
        .filter(|w| w.remaining == Some(0) && w.reset > now_unix)
        .map(|w| w.reset)
        .max()?;
    Some((Duration::from_secs(reset - now_unix) + RATE_LIMIT_SLACK).min(RATE_LIMIT_PAUSE_MAX))
}

/* ---------- remote detection ---------- */

/// A parsed `origin` remote. `host` is what we match against the hosts `gh` is
/// logged into; `owner`/`repo` build release URLs and feed the GraphQL
/// queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Remote {
    pub host: String,
    pub owner: String,
    pub repo: String,
}

/// Parse the host and `owner/repo` out of a git remote URL. Understands the
/// scp-like form (`git@host:owner/repo.git`), explicit schemes
/// (`ssh://`, `https://`, `git://`, optional user and port) and plain
/// `host/owner/repo`. Anything else — a local path, a single-segment URL —
/// returns `None`, which the callers read as "not a GitHub remote".
pub(super) fn parse_remote_url(url: &str) -> Option<Remote> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    // Strip a scheme if present; remember whether there was one, because only
    // the scp-like form treats ':' as the host/path separator.
    let (rest, scp_allowed) = match url.split_once("://") {
        Some((_scheme, rest)) => (rest, false),
        None => (url, true),
    };
    // Drop any userinfo (`git@`, `user:token@`).
    let rest = match rest.split_once('@') {
        Some((user, after)) if !user.contains('/') => after,
        _ => rest,
    };

    let (host_part, path) = if scp_allowed && let Some((h, p)) = rest.split_once(':') {
        (h, p)
    } else {
        rest.split_once('/')?
    };
    // `ssh://git@host:22/owner/repo` — drop the port.
    let host = match host_part.split_once(':') {
        Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host_part,
    };
    if host.is_empty() {
        return None;
    }

    let path = path.trim_start_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let path = path.trim_end_matches('/');
    let mut segments = path.split('/').filter(|s| !s.is_empty());
    let owner = segments.next()?;
    let repo = segments.next()?;
    Some(Remote {
        host: host.to_ascii_lowercase(),
        owner: owner.to_string(),
        repo: repo.to_string(),
    })
}

/// `git remote get-url origin` for `path`, parsed, on the blocking pool.
/// `None` when the path is not a repo, has no `origin`, or `origin` is not a
/// host/owner/repo URL.
pub(super) async fn origin_remote(path: &str) -> Option<Remote> {
    let path = path.to_string();
    tokio::task::spawn_blocking(move || {
        let out = git_cmd(&path)
            .args(["remote", "get-url", "origin"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        parse_remote_url(&String::from_utf8_lossy(&out.stdout))
    })
    .await
    .ok()
    .flatten()
}

/// True when `host` is one of the hosts `gh auth status` reports.
pub(super) fn host_is_authenticated(host: &str, hosts: &[String]) -> bool {
    hosts.iter().any(|h| h.eq_ignore_ascii_case(host))
}

/// Whether `gh` is installed and logged into `remote`'s host. Answered from
/// the cached [`status`], so pollers can ask before every read.
pub(super) async fn authorised(remote: &Remote) -> bool {
    let st = status().await;
    st.installed && host_is_authenticated(&remote.host, &st.hosts)
}

/// The gate for one-off callers: resolve `path`'s `origin` remote and keep it
/// only if `gh` is installed and logged into that host. `None` disables all
/// GitHub chrome for the path.
pub(super) async fn resolve(path: &str) -> Option<Remote> {
    let remote = origin_remote(path).await?;
    authorised(&remote).await.then_some(remote)
}

/* ---------- gh installation + auth status ---------- */

#[derive(Debug, Clone)]
struct StatusEntry {
    at: Instant,
    /// [`STATUS_EPOCH`] when the probe started; any later invalidation makes
    /// the entry stale.
    epoch: u64,
    status: GhStatus,
}

/// Bumped by every authentication failure a real call reports.
static STATUS_EPOCH: AtomicU64 = AtomicU64::new(0);

/// Holding the lock across the probe is what makes it single-flight: callers
/// arriving mid-probe wait for it and share its answer.
fn status_slot() -> &'static tokio::sync::Mutex<Option<StatusEntry>> {
    static SLOT: OnceLock<tokio::sync::Mutex<Option<StatusEntry>>> = OnceLock::new();
    SLOT.get_or_init(|| tokio::sync::Mutex::new(None))
}

fn auth_watch() -> &'static watch::Sender<u64> {
    static WATCH: OnceLock<watch::Sender<u64>> = OnceLock::new();
    WATCH.get_or_init(|| watch::Sender::new(0))
}

/// Ticks whenever the status answer changes (installed, or the set of logged-in
/// hosts). Pollers hold one and resolve their remote again on a change.
pub(super) fn auth_changes() -> watch::Receiver<u64> {
    auth_watch().subscribe()
}

fn invalidate_status() {
    STATUS_EPOCH.fetch_add(1, Ordering::AcqRel);
}

fn usable(st: &GhStatus) -> bool {
    st.installed && !st.hosts.is_empty()
}

/// Installation + auth snapshot for the poll path: a positive answer is kept
/// until an authentication failure or an explicit re-check replaces it; a
/// negative one is re-probed after [`NEGATIVE_STATUS_TTL`].
pub async fn status() -> GhStatus {
    cached_status(|st| (!usable(st)).then_some(NEGATIVE_STATUS_TTL)).await
}

/// The explicit check: re-probe unless a positive answer is younger than
/// [`STATUS_RECHECK_FLOOR`].
async fn recheck_status() -> GhStatus {
    cached_status(|st| {
        Some(if usable(st) {
            STATUS_RECHECK_FLOOR
        } else {
            Duration::ZERO
        })
    })
    .await
}

/// `max_age(answer)` is how old a cached answer may be; `None` means no limit.
async fn cached_status(max_age: impl Fn(&GhStatus) -> Option<Duration>) -> GhStatus {
    let mut slot = status_slot().lock().await;
    let epoch = STATUS_EPOCH.load(Ordering::Acquire);
    if let Some(entry) = slot.as_ref()
        && entry.epoch == epoch
        && max_age(&entry.status).is_none_or(|max| entry.at.elapsed() < max)
    {
        return entry.status.clone();
    }
    let fresh = probe_status().await;
    let changed = slot.as_ref().is_some_and(|prev| {
        prev.status.installed != fresh.installed || prev.status.hosts != fresh.hosts
    });
    *slot = Some(StatusEntry {
        at: Instant::now(),
        epoch,
        status: fresh.clone(),
    });
    drop(slot);
    if changed {
        info!(installed = fresh.installed, hosts = ?fresh.hosts, "github: gh status changed");
        auth_watch().send_modify(|n| *n = n.wrapping_add(1));
    }
    fresh
}

async fn probe_status() -> GhStatus {
    let Some(path) = gh_binary() else {
        return GhStatus {
            installed: false,
            error: Some("gh not found on PATH".to_string()),
            ..GhStatus::default()
        };
    };
    // gh resolves the cwd for repo context; `--version` and `auth status` need
    // none, so run them somewhere that always exists. `exec`, not `run`: a
    // logged-out `auth status` mentions `gh auth login`, which must not
    // invalidate the very answer being probed.
    let cwd = std::env::temp_dir();
    let version = match exec(&cwd, &["--version"]).await {
        Ok(out) => parse_version(&out.stdout),
        Err(e) => {
            warn!(error = %e, "github: gh --version failed");
            None
        }
    };
    let (hosts, error) = match exec(&cwd, &["auth", "status"]).await {
        // gh has printed the auth report to stderr in some versions and stdout
        // in others — read both rather than guess.
        Ok(out) => {
            let hosts = parse_auth_hosts(&format!("{}\n{}", out.stdout, out.stderr));
            let error = if hosts.is_empty() {
                Some(if out.stderr.is_empty() {
                    "gh is not logged in to any host".to_string()
                } else {
                    out.stderr
                })
            } else {
                None
            };
            (hosts, error)
        }
        Err(e) => (Vec::new(), Some(e)),
    };
    debug!(?hosts, ?version, "github: gh status probed");
    GhStatus {
        installed: true,
        version,
        path: Some(path.to_string_lossy().into_owned()),
        hosts,
        error,
    }
}

/// `gh version 2.62.0 (2024-11-14)` → `2.62.0`.
pub(super) fn parse_version(raw: &str) -> Option<String> {
    raw.lines()
        .find(|l| l.contains("gh version"))
        .and_then(|l| l.split_whitespace().nth(2))
        .map(str::to_string)
}

/// Pull every host out of `gh auth status`. The line raum keys on is
/// `✓ Logged in to github.com account <user> (keyring)`; older versions say
/// `as <user>` instead of `account <user>`, and both are covered because we
/// only read the token right after "Logged in to".
pub(super) fn parse_auth_hosts(raw: &str) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for line in raw.lines() {
        let Some((_, rest)) = line.split_once("Logged in to ") else {
            continue;
        };
        let Some(host) = rest.split_whitespace().next() else {
            continue;
        };
        let host = host.trim().to_ascii_lowercase();
        if !host.is_empty() && !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    hosts
}

/// `GhStatus` for the settings prerequisite row and the frontend's feature
/// gate. Never fails — a missing `gh` is a normal, reportable state. Called on
/// launch, on window focus and by Re-check, so it re-probes (see
/// [`STATUS_RECHECK_FLOOR`]) where the poll path trusts its cache.
#[tauri::command]
pub async fn github_status() -> Result<GhStatus, String> {
    Ok(recheck_status().await)
}
