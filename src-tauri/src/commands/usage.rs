//! Harness usage readout: how much each installed harness consumed in the
//! last 5 h / today / 7 days, against the user's budgets and the provider
//! limits the harness itself reported.
//!
//! The work happens in `raum_core::usage`; this module owns the lifecycle:
//!
//! * **Lazy.** Nothing is scanned until the frontend first asks for a report
//!   (`usage_report`). The first scan reads every transcript touched in the
//!   last week — a few hundred milliseconds on a warm page cache for ~2 GB of
//!   transcripts, spread over threads — on a blocking thread; later passes
//!   only read appended bytes (tens of milliseconds).
//! * **Last report first.** Each changed report is saved
//!   (`state/usage/report.json`); at the next launch a recent one from the
//!   same local day answers the first ask at once, and the first pass
//!   replaces it with `usage-changed`.
//! * **Focus-gated.** The refresh tick runs only while the main window is
//!   focused, and only for harnesses whose binary is on `PATH`. Regaining
//!   focus triggers one catch-up pass.
//! * **Emit on change.** A `usage-changed` event carries the new report only
//!   when its content differs from the last one.
//! * **Soft budgets.** Crossing a budget changes the report (and the UI
//!   warns); nothing here ever touches a running session.
//!
//! * **Turn-end refresh.** A harness completing a turn or going idle / waiting
//!   triggers a debounced pass, so per-chat numbers follow the conversation.
//! * **Exact plan limits on demand.** Before a pass, when due, raum asks the
//!   harnesses themselves (`raum_core::usage::live`): a tiny headless Claude
//!   probe for its `rate_limit_event` (at most every `claude_probe_minutes`,
//!   only after a Claude turn or when no fresh reading exists, or on an
//!   explicit refresh) and `codex app-server`'s `account/rateLimits/read`
//!   (every `codex_rate_limits_minutes`). Readings from other code
//!   (`record_claude_rate_limit`) and the opt-in status-line tap are free
//!   extras. Readings and the learned calibration live in
//!   `state/usage/readings.json`; the estimate is only the fallback.
//!
//! Local files only: no network, no provider APIs (see `docs/privacy.md`).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use raum_core::agent::{AgentKind, AgentState};
use raum_core::agent_state::AgentStateChanged;
use raum_core::config::Config;
use raum_core::usage::billing::{
    ClaudeAccount, ClaudeBillingInputs, claude_billing, claude_settings_api_reason, codex_billing,
    opencode_billing, read_claude_account,
};
use raum_core::usage::live::{
    CodexRateLimits, MIN_MANUAL_PROBE_MS, ORIGIN_CLAUDE_PROBE, ORIGIN_CODEX_APP_SERVER,
    drain_recorded_claude_readings, parse_codex_rate_limits, read_codex_rate_limits,
    run_claude_probe,
};
use raum_core::usage::plan::compact_readings;
use raum_core::usage::statusline::{
    INNER_SCRIPT, OVERLAY_SETTINGS, StatusSnapshot, TAP_SCRIPT, inject_settings_flag,
    overlay_settings, read_tap_dir, tap_script, user_status_line,
};
use raum_core::usage::{
    BillingInfo, BillingMode, Calibration, Calibrations, ChatRequest, HarnessContext,
    LiveSourceStatus, PlanReading, PriceTable, ReportContext, SourceMeta, USAGE_KINDS, UsageConfig,
    UsageReport, UsageScanner, UsageSources, WEEK_MS, build_report, horizon_ms,
    time::{LocalClock, now_ms},
};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};
use tokio::sync::Notify;
use tracing::{debug, info, warn};

use crate::commands::worktree::main_repo_root;
use crate::state::AppHandleState;

/// Refresh cadence while the window is focused.
const TICK: Duration = Duration::from_secs(60);
/// Let a focus-gain stampede (webview probes, status catch-up) settle first.
const FOCUS_SETTLE: Duration = Duration::from_secs(2);
/// A focus gain within this long of the last pass does not trigger another.
const FOCUS_MIN_GAP_MS: i64 = 20_000;
/// How long the "which harness binaries are on PATH" answer is trusted.
const INSTALL_PROBE_TTL: Duration = Duration::from_secs(600);
/// A turn just ended; let the transcript and status line flush first.
const TURN_END_SETTLE: Duration = Duration::from_millis(1500);
/// Plan readings older than this are forgotten (a weekly window plus slack).
const READINGS_KEEP_MS: i64 = WEEK_MS + 24 * 60 * 60 * 1000;
/// The saved report is shown at launch only if it is at most this old.
const SNAPSHOT_MAX_AGE_MS: i64 = 60 * 60 * 1000;

pub const USAGE_CHANGED_EVENT: &str = "usage-changed";

struct Inner {
    app: tauri::AppHandle,
    focused: AtomicBool,
    started: AtomicBool,
    /// The saved report was looked at (once per launch).
    restore_tried: AtomicBool,
    /// The frontend's local calendar (UTC offsets over time).
    clock: Mutex<LocalClock>,
    last_refresh_ms: AtomicI64,
    wake: Notify,
    /// Serialises aggregation passes; the scanner itself is only touched
    /// on the blocking pool while this is held.
    refresh_gate: tokio::sync::Mutex<()>,
    /// Serialises the live readers (a Claude probe can take 90 s) apart
    /// from `refresh_gate`, so a running probe never holds up a report
    /// (a settings save, a new UTC offset).
    live_gate: tokio::sync::Mutex<()>,
    scanner: Mutex<UsageScanner>,
    last: Mutex<Option<UsageReport>>,
    installed: Mutex<Option<(Instant, Vec<AgentKind>)>>,
    /// cwd → main repository root (or `None`), cached for the app's life:
    /// a directory's repository does not change.
    repo_roots: Mutex<HashMap<Arc<str>, Option<PathBuf>>>,
    /// Persisted Claude status-line readings + learned calibrations.
    log: Mutex<Option<ReadingLog>>,
    /// `~/.claude.json` account, re-read when its mtime changes.
    claude_account: Mutex<Option<(SystemTime, Option<ClaudeAccount>)>>,
    live: Mutex<LiveState>,
    last_claude_probe_ms: AtomicI64,
    last_codex_read_ms: AtomicI64,
    /// A Claude / Codex turn ended since the last read.
    claude_turn_pending: AtomicBool,
    codex_turn_pending: AtomicBool,
}

/// `state/usage/readings.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ReadingLog {
    /// There are changes that have yet to reach disk.
    #[serde(skip)]
    dirty: bool,
    /// Claude Code plan readings: probe, recorded events, status-line taps.
    claude_readings: Vec<PlanReading>,
    /// Codex app-server readings (rollout readings are re-read from disk).
    codex_readings: Vec<PlanReading>,
    /// Learned calibration per harness tag, per window kind.
    calibrations: BTreeMap<String, Calibrations>,
    /// The Claude probe's own runs — it writes no transcript, so this is
    /// the only record of what it consumed.
    probe_runs: Vec<ProbeRun>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ProbeRun {
    at_ms: i64,
    tokens: u64,
    cost_usd: f64,
}

/// Results of the on-demand readers, kept between passes.
#[derive(Debug, Default)]
struct LiveState {
    claude_last_ok_ms: Option<i64>,
    claude_last_error: Option<String>,
    /// `system/init.apiKeySource` from the last probe (`none` = claude.ai).
    claude_api_key_source: Option<String>,
    codex_last_ok_ms: Option<i64>,
    codex_last_error: Option<String>,
    codex: Option<CodexRateLimits>,
}

/// Managed Tauri state; cheap to clone.
#[derive(Clone)]
pub struct UsageService {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for UsageService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageService")
            .field("started", &self.inner.started.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl UsageService {
    fn new(app: tauri::AppHandle) -> Self {
        let home = dirs::home_dir().unwrap_or_default();
        Self {
            inner: Arc::new(Inner {
                app,
                focused: AtomicBool::new(true),
                started: AtomicBool::new(false),
                restore_tried: AtomicBool::new(false),
                clock: Mutex::new(LocalClock::default()),
                last_refresh_ms: AtomicI64::new(0),
                wake: Notify::new(),
                refresh_gate: tokio::sync::Mutex::new(()),
                live_gate: tokio::sync::Mutex::new(()),
                scanner: Mutex::new(UsageScanner::new(UsageSources::discover(&home))),
                last: Mutex::new(None),
                installed: Mutex::new(None),
                repo_roots: Mutex::new(HashMap::new()),
                log: Mutex::new(None),
                claude_account: Mutex::new(None),
                live: Mutex::new(LiveState::default()),
                last_claude_probe_ms: AtomicI64::new(0),
                last_codex_read_ms: AtomicI64::new(0),
                claude_turn_pending: AtomicBool::new(false),
                codex_turn_pending: AtomicBool::new(false),
            }),
        }
    }

    fn set_focused(&self, focused: bool) {
        self.inner.focused.store(focused, Ordering::Relaxed);
        let recent =
            now_ms() - self.inner.last_refresh_ms.load(Ordering::Relaxed) < FOCUS_MIN_GAP_MS;
        if focused && self.inner.started.load(Ordering::Relaxed) && !recent {
            self.inner.wake.notify_one();
        }
    }

    /// Adopt the frontend's calendar: its offset transitions when it sent
    /// them, else its current offset alone. Returns `true` when it changed
    /// (the cached report is stale).
    fn set_clock(&self, minutes: Option<i32>, transitions: Option<Vec<(i64, i32)>>) -> bool {
        let Some(minutes) = minutes.filter(|m| (-14 * 60..=14 * 60).contains(m)) else {
            return false;
        };
        let clock = LocalClock::from_transitions(transitions.unwrap_or_default(), minutes);
        let mut slot = self
            .inner
            .clock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *slot == clock {
            return false;
        }
        *slot = clock;
        true
    }

    /// Start the focus-gated refresh loop (idempotent).
    fn ensure_started(&self) {
        if self.inner.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let service = self.clone();
        let mut turns = {
            let state: tauri::State<'_, AppHandleState> = self.inner.app.state();
            state.agent_events.tx.subscribe()
        };
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::select! {
                    () = service.inner.wake.notified() => {
                        tokio::time::sleep(FOCUS_SETTLE).await;
                    }
                    () = tokio::time::sleep(TICK) => {
                        if !service.inner.focused.load(Ordering::Relaxed) {
                            continue;
                        }
                    }
                    ev = turns.recv() => {
                        let turn_ended = match ev {
                            Ok(ev) => service.record_turn_end(&ev),
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                                // Bus gone (shutdown); fall back to the timer.
                                turns = tokio::sync::broadcast::channel(1).1;
                                false
                            }
                        };
                        if !turn_ended || !service.inner.focused.load(Ordering::Relaxed) {
                            continue;
                        }
                        tokio::time::sleep(TURN_END_SETTLE).await;
                        // Collapse the refresh while retaining each harness's pending read.
                        while let Ok(ev) = turns.try_recv() {
                            service.record_turn_end(&ev);
                        }
                    }
                }
                if let Err(e) = service.refresh().await {
                    warn!(error = %e, "usage: refresh failed");
                }
            }
        });
    }

    fn record_turn_end(&self, ev: &AgentStateChanged) -> bool {
        if !is_usage_turn_end(ev) {
            return false;
        }
        match ev.harness {
            AgentKind::ClaudeCode => self
                .inner
                .claude_turn_pending
                .store(true, Ordering::Relaxed),
            AgentKind::Codex => self.inner.codex_turn_pending.store(true, Ordering::Relaxed),
            _ => {}
        }
        true
    }

    fn cached(&self) -> Option<UsageReport> {
        self.inner.last.lock().ok().and_then(|g| g.clone())
    }

    /// The report the last run saved, adopted as the current one while
    /// there is none yet, if [`snapshot_usable`]. Tried once per launch.
    fn restore_snapshot(&self) -> Option<UsageReport> {
        if self.inner.restore_tried.swap(true, Ordering::SeqCst) {
            return None;
        }
        let report: UsageReport =
            serde_json::from_slice(&std::fs::read(report_file()).ok()?).ok()?;
        let clock = self
            .inner
            .clock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if !snapshot_usable(&report, &clock, now_ms()) {
            return None;
        }
        let mut last = self
            .inner
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if last.is_some() {
            // A pass finished meanwhile; its report is newer.
            return None;
        }
        *last = Some(report.clone());
        Some(report)
    }

    /// Run a pass without the live readers in the background, then let the
    /// loop run those that are due.
    fn spawn_pass(&self) {
        let service = self.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = service.pass(None).await {
                warn!(error = %e, "usage: refresh failed");
            }
            service.inner.wake.notify_one();
        });
    }

    /// One full pass: scan, aggregate, emit on change. Returns the report.
    async fn refresh(&self) -> Result<UsageReport, String> {
        self.refresh_with(false).await
    }

    /// `manual`: an explicit user refresh — live readers may run sooner
    /// than their interval (never more than once a minute).
    async fn refresh_with(&self, manual: bool) -> Result<UsageReport, String> {
        self.pass(Some(manual)).await
    }

    /// One pass. `live`: `None` skips the on-demand readers (the first
    /// report must not wait seconds for a probe); `Some(manual)` runs those
    /// that are due.
    async fn pass(&self, live: Option<bool>) -> Result<UsageReport, String> {
        if let Some(manual) = live {
            let _live = self.inner.live_gate.lock().await;
            run_live_readers(&self.inner, manual).await;
        }
        let _gate = self.inner.refresh_gate.lock().await;
        let inner = self.inner.clone();
        let report = tokio::task::spawn_blocking(move || compute(&inner))
            .await
            .map_err(|e| format!("usage refresh task: {e}"))?;
        self.inner
            .last_refresh_ms
            .store(report.generated_at_ms, Ordering::Relaxed);
        // Let doppel pace its background work on the same readings.
        for harness in &report.harnesses {
            let fullest = harness
                .plan_windows
                .iter()
                .filter(|w| {
                    report.enabled
                        && w.source != raum_core::usage::ReadingSource::Estimated
                        && w.observed_at_ms.is_some()
                })
                .max_by(|a, b| a.used_percent.total_cmp(&b.used_percent));
            raum_core::usage::publish_plan_use(harness.kind, fullest.cloned());
            let newest = harness
                .models
                .iter()
                .filter_map(|m| Some((m.totals.last_ms?, &m.model)))
                .max_by_key(|(at, _)| *at)
                .filter(|_| report.enabled)
                .map(|(_, model)| model.clone());
            raum_core::usage::publish_latest_model(harness.kind, newest);
        }
        let changed = {
            let mut last = self
                .inner
                .last
                .lock()
                .map_err(|_| "usage: report mutex poisoned".to_string())?;
            let changed = last.as_ref().is_none_or(|prev| !prev.same_content(&report));
            *last = Some(report.clone());
            changed
        };
        if changed {
            if let Err(e) = self.inner.app.emit(USAGE_CHANGED_EVENT, &report) {
                warn!(error = %e, "usage: emit failed");
            }
            // For the next launch's first ask; still under `refresh_gate`,
            // so an older report never overwrites a newer one.
            let snapshot = report.clone();
            let _ = tokio::task::spawn_blocking(move || save_snapshot(&snapshot)).await;
        }
        Ok(report)
    }
}

/// A saved report may stand in for a fresh one when it is recent, from the
/// same local day (its "today" is still today) and the same UTC offset.
fn snapshot_usable(report: &UsageReport, clock: &LocalClock, now: i64) -> bool {
    let age = now - report.generated_at_ms;
    (0..=SNAPSHOT_MAX_AGE_MS).contains(&age)
        && report.utc_offset_minutes == clock.offset_at(now)
        && clock.day_number(report.generated_at_ms) == clock.day_number(now)
}

fn save_snapshot(report: &UsageReport) {
    let result = serde_json::to_vec(report)
        .map_err(|e| e.to_string())
        .and_then(|bytes| {
            raum_core::atomic_write(&report_file(), &bytes).map_err(|e| e.to_string())
        });
    if let Err(error) = result {
        debug!(%error, "usage: could not save the report");
    }
}

fn is_usage_turn_end(ev: &AgentStateChanged) -> bool {
    !ev.seeded
        && ev.harness != AgentKind::Shell
        && matches!(
            ev.to,
            AgentState::Completed | AgentState::Idle | AgentState::Waiting
        )
}

fn read_config(app: &tauri::AppHandle) -> Config {
    let state: tauri::State<'_, AppHandleState> = app.state();
    let store = state
        .config_store
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    store.read_config().unwrap_or_default()
}

/// `[usage]` as read from disk, sanitized: a hand-edited
/// `claude_probe_minutes = 0` would otherwise probe (a real model call)
/// after every Claude turn, and `warn_percent = 0` warn on every budget.
fn usage_config(app: &tauri::AppHandle) -> UsageConfig {
    let mut usage = read_config(app).usage;
    usage.sanitize();
    usage
}

/// Harness binaries on `PATH`, re-probed every [`INSTALL_PROBE_TTL`].
fn installed_kinds(inner: &Inner) -> Vec<AgentKind> {
    let mut slot = inner
        .installed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, kinds)) = slot.as_ref()
        && at.elapsed() < INSTALL_PROBE_TTL
    {
        return kinds.clone();
    }
    let kinds: Vec<AgentKind> = USAGE_KINDS
        .iter()
        .copied()
        .filter(|k| which::which(k.binary_name()).is_ok())
        .collect();
    *slot = Some((Instant::now(), kinds.clone()));
    kinds
}

/// Raum projects, for attributing usage to one.
struct ProjectIndex {
    /// `(main repository root, slug)`.
    repo_roots: Vec<(PathBuf, String)>,
    /// `(project root, slug)`, longest root first.
    prefixes: Vec<(PathBuf, String)>,
    /// harness session id → slug, from `sessions.toml`.
    sessions: HashMap<String, String>,
}

fn project_index(app: &tauri::AppHandle) -> ProjectIndex {
    let state: tauri::State<'_, AppHandleState> = app.state();
    let store = state
        .config_store
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut index = ProjectIndex {
        repo_roots: Vec::new(),
        prefixes: Vec::new(),
        sessions: HashMap::new(),
    };
    for slug in store.list_project_slugs().unwrap_or_default() {
        let Ok(Some(project)) = store.read_project(&slug) else {
            continue;
        };
        if let Some(root) = main_repo_root(&project.root_path) {
            index.repo_roots.push((root, slug.clone()));
        }
        let root = std::fs::canonicalize(&project.root_path).unwrap_or(project.root_path);
        index.prefixes.push((root, slug));
    }
    // Longest prefix first, so a project nested in another wins.
    index
        .prefixes
        .sort_by_key(|(root, _)| std::cmp::Reverse(root.as_os_str().len()));
    if let Ok(sessions) = store.read_sessions() {
        for row in sessions.sessions {
            if let (Some(id), Some(slug)) = (row.harness_session_id, row.project_slug) {
                index.sessions.insert(id, slug);
            }
        }
    }
    index
}

/// Main repository root of the repository containing `cwd`: the nearest
/// ancestor with a `.git`, resolved through a linked worktree's pointer.
fn repo_root_of(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .and_then(main_repo_root)
}

fn attribute(inner: &Inner, index: &ProjectIndex, meta: &SourceMeta) -> Option<String> {
    // A session raum launched is attributed by its own record — exact even
    // when its worktree has since been deleted.
    if let Some(slug) = meta
        .session_id
        .as_deref()
        .and_then(|id| index.sessions.get(id))
    {
        return Some(slug.clone());
    }
    let cwd = meta.cwd.as_ref()?;
    let root = {
        let mut cache = inner
            .repo_roots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache
            .entry(cwd.clone())
            .or_insert_with(|| repo_root_of(Path::new(&**cwd)))
            .clone()
    };
    if let Some(root) = root
        && let Some((_, slug)) = index.repo_roots.iter().find(|(r, _)| *r == root)
    {
        return Some(slug.clone());
    }
    let path = Path::new(&**cwd);
    index
        .prefixes
        .iter()
        .find(|(root, _)| path.starts_with(root))
        .map(|(_, slug)| slug.clone())
}

fn compute(inner: &Inner) -> UsageReport {
    let started = Instant::now();
    let usage = usage_config(&inner.app);
    let now = now_ms();
    let clock = inner
        .clock
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let installed = installed_kinds(inner);
    let prices = PriceTable::with_overrides(&usage.prices);
    let index = project_index(&inner.app);

    // Claude Code status-line taps: newest snapshot per raum pane.
    let snapshots = if usage.enabled && usage.claude_statusline {
        read_tap_dir(&tap_dir())
    } else {
        Vec::new()
    };
    let mut log_guard = inner
        .log
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let log = log_guard.get_or_insert_with(load_log);
    let before = log.clone();
    let mut readings = std::mem::take(&mut log.claude_readings);
    readings.extend(snapshots.iter().flat_map(|s| s.readings.iter().cloned()));
    // Free readings other code handed over (`record_claude_rate_limit`).
    readings.extend(drain_recorded_claude_readings());
    log.claude_readings = compact_readings(&readings, now - READINGS_KEEP_MS);
    log.codex_readings = compact_readings(&log.codex_readings, now - READINGS_KEEP_MS);
    log.probe_runs.retain(|r| r.at_ms >= now - WEEK_MS);
    let live = inner
        .live
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let mut scanner = inner
        .scanner
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let kinds: Vec<AgentKind> = if usage.enabled {
        installed
            .iter()
            .copied()
            .filter(|k| scanner.sources().has_data(*k))
            .collect()
    } else {
        Vec::new()
    };
    scanner.refresh(&kinds, horizon_ms(now, &clock));

    let claude_ctx = HarnessContext {
        installed: installed.contains(&AgentKind::ClaudeCode),
        billing: claude_billing(&ClaudeBillingInputs {
            has_plan_readings: log.claude_readings.iter().any(|r| {
                matches!(r.kind.as_str(), "five_hour" | "seven_day")
                    && r.observed_at_ms >= now - READINGS_KEEP_MS
            }),
            api_reason: live
                .claude_api_key_source
                .as_deref()
                .filter(|s| *s != "none")
                .map(|_| "Claude Code reports an API-key login")
                .or_else(claude_api_reason),
            account: claude_account(inner),
        }),
        extra_readings: log.claude_readings.clone(),
        prior: log
            .calibrations
            .get("claude-code")
            .cloned()
            .unwrap_or_default(),
        live_source: Some(LiveSourceStatus {
            name: ORIGIN_CLAUDE_PROBE.to_string(),
            enabled: usage.claude_probe,
            last_ok_ms: live.claude_last_ok_ms,
            last_error: live.claude_last_error.clone(),
            runs_7d: log.probe_runs.len() as u32,
            tokens_7d: log.probe_runs.iter().map(|r| r.tokens).sum(),
            cost_usd_7d: log.probe_runs.iter().map(|r| r.cost_usd).sum(),
        }),
    };
    let codex_ctx = HarnessContext {
        installed: installed.contains(&AgentKind::Codex),
        billing: live.codex.as_ref().map_or_else(
            || {
                codex_billing(
                    scanner.latest_limits(AgentKind::Codex),
                    scanner.has_records(AgentKind::Codex),
                )
            },
            codex_live_billing,
        ),
        extra_readings: log.codex_readings.clone(),
        prior: log.calibrations.get("codex").cloned().unwrap_or_default(),
        live_source: Some(LiveSourceStatus {
            name: ORIGIN_CODEX_APP_SERVER.to_string(),
            enabled: usage.codex_rate_limits,
            last_ok_ms: live.codex_last_ok_ms,
            last_error: live.codex_last_error.clone(),
            ..LiveSourceStatus::default()
        }),
    };
    let opencode_ctx = HarnessContext {
        installed: installed.contains(&AgentKind::OpenCode),
        billing: opencode_billing(),
        ..HarnessContext::default()
    };
    let chats = chat_requests(&inner.app, &snapshots);
    let ctx = ReportContext {
        now_ms: now,
        clock: &clock,
        config: &usage,
        prices: &prices,
    };
    let report = build_report(
        &scanner,
        &ctx,
        &[
            (AgentKind::ClaudeCode, claude_ctx),
            (AgentKind::Codex, codex_ctx),
            (AgentKind::OpenCode, opencode_ctx),
        ],
        &chats,
        &mut |meta| attribute(inner, &index, meta),
    );

    // Remember what the readings taught us, so the next window (before its
    // first reading) can still be estimated.
    for h in &report.harnesses {
        let tag = match h.kind {
            AgentKind::ClaudeCode => "claude-code",
            AgentKind::Codex => "codex",
            _ => continue,
        };
        for w in &h.plan_windows {
            if let Some(rate) = w.usd_per_percent
                && w.calibration_samples > 0
            {
                let entry = log.calibrations.entry(tag.to_string()).or_default();
                let fresh = Calibration {
                    usd_per_percent: rate,
                    samples: w.calibration_samples,
                    updated_at_ms: now,
                };
                if entry
                    .get(&w.kind)
                    .is_none_or(|c| (c.usd_per_percent - rate).abs() > 1e-9)
                {
                    entry.insert(w.kind.clone(), fresh);
                }
            }
        }
    }
    persist_log(log, &before, &log_file());
    let (claude, codex, opencode) = scanner.tracked();
    let elapsed = started.elapsed();
    if elapsed > Duration::from_millis(500) {
        info!(?elapsed, claude, codex, opencode, "usage: refresh");
    } else {
        debug!(?elapsed, claude, codex, opencode, "usage: refresh");
    }
    report
}

/// Codex billing from an app-server answer: plan windows → subscription;
/// credits without windows → credits (with the balance).
fn codex_live_billing(c: &CodexRateLimits) -> BillingInfo {
    let has_windows = c.readings.iter().any(|r| r.kind != "spend_limit");
    let mode = if has_windows {
        BillingMode::Subscription
    } else if c.has_credits == Some(true) {
        BillingMode::Credits
    } else if c.plan.is_some() {
        BillingMode::Subscription
    } else {
        BillingMode::Unknown
    };
    BillingInfo {
        mode,
        plan: c.plan.clone(),
        source: "codex app-server account/rateLimits/read".to_string(),
        credits_balance: c
            .credits_balance
            .filter(|_| c.unlimited_credits != Some(true)),
    }
}

fn due(last_ms: i64, now: i64, interval_ms: i64, manual: bool) -> bool {
    let since = now - last_ms;
    if manual {
        since >= MIN_MANUAL_PROBE_MS
    } else {
        since >= interval_ms
    }
}

/// Run the on-demand readers that are due. Never fails the pass: errors are
/// kept for the readout and the estimate stays the fallback.
async fn run_live_readers(inner: &Arc<Inner>, manual: bool) {
    let usage = usage_config(&inner.app);
    if !usage.enabled {
        return;
    }
    let now = now_ms();
    let installed = installed_kinds(inner);
    let minute = 60_000_i64;

    // --- Claude probe -------------------------------------------------
    let reported_api_login = inner.live.lock().is_ok_and(|l| {
        l.claude_api_key_source
            .as_deref()
            .is_some_and(|s| s != "none")
    });
    let interval = i64::from(usage.claude_probe_minutes) * minute;
    let last = inner.last_claude_probe_ms.load(Ordering::Relaxed);
    let has_fresh_reading = inner
        .log
        .lock()
        .ok()
        .and_then(|g| {
            g.as_ref().map(|l| {
                l.claude_readings
                    .iter()
                    .any(|r| r.observed_at_ms >= now - interval)
            })
        })
        .unwrap_or(false);
    let wanted = manual || inner.claude_turn_pending.load(Ordering::Relaxed) || !has_fresh_reading;
    if usage.claude_probe
        && !reported_api_login
        && installed.contains(&AgentKind::ClaudeCode)
        && wanted
        && due(last, now, interval, manual)
        && claude_api_reason().is_none()
        && let Ok(program) = which::which("claude")
    {
        inner.last_claude_probe_ms.store(now, Ordering::Relaxed);
        inner.claude_turn_pending.store(false, Ordering::Relaxed);
        let cwd = raum_core::paths::state_dir().join("usage").join("probe");
        let _ = std::fs::create_dir_all(&cwd);
        let result = run_claude_probe(program.as_os_str(), &cwd, Duration::from_secs(90)).await;
        let mut live = inner
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match result {
            Ok(outcome) => {
                live.claude_api_key_source
                    .clone_from(&outcome.api_key_source);
                if outcome.saw_rate_limit_event || !outcome.readings.is_empty() {
                    live.claude_last_ok_ms = Some(now);
                    live.claude_last_error = None;
                } else {
                    live.claude_last_error =
                        Some("no rate_limit_event (API-key login or plan without limits)".into());
                }
                drop(live);
                let mut guard = inner
                    .log
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let log = guard.get_or_insert_with(load_log);
                log.dirty |= !outcome.readings.is_empty() || outcome.usage.is_some();
                log.claude_readings.extend(outcome.readings);
                if let Some(u) = outcome.usage {
                    log.probe_runs.push(ProbeRun {
                        at_ms: now,
                        tokens: u.total_tokens(),
                        cost_usd: outcome.cost_usd.unwrap_or(0.0),
                    });
                }
            }
            Err(e) => {
                debug!(error = %e, "usage: claude probe failed");
                live.claude_last_error = Some(e);
            }
        }
    }

    // --- Codex app-server ---------------------------------------------
    let interval = i64::from(usage.codex_rate_limits_minutes) * minute;
    let last = inner.last_codex_read_ms.load(Ordering::Relaxed);
    let codex_manual = manual || inner.codex_turn_pending.load(Ordering::Relaxed);
    if usage.codex_rate_limits
        && installed.contains(&AgentKind::Codex)
        && due(last, now, interval, codex_manual)
        && let Ok(program) = which::which("codex")
    {
        inner.last_codex_read_ms.store(now, Ordering::Relaxed);
        inner.codex_turn_pending.store(false, Ordering::Relaxed);
        let result =
            read_codex_rate_limits(program.as_os_str(), ["app-server"], Duration::from_secs(15))
                .await;
        let mut live = inner
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match result {
            Ok(value) => {
                let parsed = parse_codex_rate_limits(&value, now);
                live.codex_last_ok_ms = Some(now);
                live.codex_last_error = None;
                let readings = parsed.readings.clone();
                live.codex = Some(parsed);
                drop(live);
                let mut guard = inner
                    .log
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let log = guard.get_or_insert_with(load_log);
                log.dirty |= !readings.is_empty();
                log.codex_readings.extend(readings);
            }
            Err(e) => {
                debug!(error = %e, "usage: codex app-server read failed");
                live.codex_last_error = Some(e);
            }
        }
    }
}

fn usage_dir() -> PathBuf {
    raum_core::paths::config_root().join("usage")
}

fn tap_dir() -> PathBuf {
    raum_core::paths::state_dir()
        .join("usage")
        .join("claude-statusline")
}

fn log_file() -> PathBuf {
    raum_core::paths::state_dir()
        .join("usage")
        .join("readings.json")
}

fn report_file() -> PathBuf {
    raum_core::paths::state_dir()
        .join("usage")
        .join("report.json")
}

fn load_log() -> ReadingLog {
    std::fs::read(log_file())
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

fn persist_log(log: &mut ReadingLog, before: &ReadingLog, path: &Path) {
    if !log.dirty && log == before {
        return;
    }
    let result = serde_json::to_vec_pretty(log)
        .map_err(|e| e.to_string())
        .and_then(|bytes| raum_core::atomic_write(path, &bytes).map_err(|e| e.to_string()));
    log.dirty = result.is_err();
    if let Err(error) = result {
        warn!(%error, "usage: could not save readings");
    }
}

/// Claude Code's config directory (`$CLAUDE_CONFIG_DIR`, else `~/.claude`).
fn claude_config_dir() -> Option<PathBuf> {
    match std::env::var("CLAUDE_CONFIG_DIR") {
        Ok(dir) if !dir.trim().is_empty() => Some(PathBuf::from(
            dir.split(',').next().unwrap_or_default().trim(),
        )),
        _ => dirs::home_dir().map(|h| h.join(".claude")),
    }
}

/// `~/.claude.json` (or `$CLAUDE_CONFIG_DIR/.claude.json`).
fn claude_json_path() -> Option<PathBuf> {
    match std::env::var("CLAUDE_CONFIG_DIR") {
        Ok(dir) if !dir.trim().is_empty() => claude_config_dir().map(|d| d.join(".claude.json")),
        _ => dirs::home_dir().map(|h| h.join(".claude.json")),
    }
}

fn claude_api_reason() -> Option<&'static str> {
    let env_set = |k: &str| std::env::var(k).is_ok_and(|v| !v.trim().is_empty());
    if env_set("ANTHROPIC_API_KEY") {
        return Some("ANTHROPIC_API_KEY in raum's environment");
    }
    let settings = claude_config_dir()?.join("settings.json");
    std::fs::read(settings)
        .ok()
        .and_then(|raw| claude_settings_api_reason(&raw))
}

/// The account cached in `~/.claude.json`, re-parsed only when it changes
/// (it is a large, frequently rewritten file).
fn claude_account(inner: &Inner) -> Option<ClaudeAccount> {
    let path = claude_json_path()?;
    let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok()?;
    let mut slot = inner
        .claude_account
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, account)) = slot.as_ref()
        && *at == mtime
    {
        return account.clone();
    }
    let account = read_claude_account(&path);
    *slot = Some((mtime, account.clone()));
    account
}

/// The sessions raum tracks, as per-chat requests. A Claude pane whose
/// harness id was not captured yet is matched through its status-line tap.
fn chat_requests(app: &tauri::AppHandle, snapshots: &[StatusSnapshot]) -> Vec<ChatRequest> {
    let state: tauri::State<'_, AppHandleState> = app.state();
    let rows = {
        let store = state
            .config_store
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        store
            .read_sessions()
            .map(|s| s.sessions)
            .unwrap_or_default()
    };
    rows.into_iter()
        .filter(|row| row.kind != AgentKind::Shell)
        .filter_map(|row| {
            let snap = snapshots
                .iter()
                .find(|s| s.raum_session_id == row.session_id);
            let id = row
                .harness_session_id
                .clone()
                .or_else(|| snap.and_then(|s| s.session_id.clone()))?;
            let exact_context = snap
                .filter(|s| s.session_id.as_deref() == Some(id.as_str()))
                .and_then(|s| s.context.clone());
            Some(ChatRequest {
                raum_session_id: Some(row.session_id),
                kind: row.kind,
                harness_session_id: id,
                exact_context,
            })
        })
        .collect()
}

fn write_if_changed(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if std::fs::read(path).is_ok_and(|cur| cur == bytes) {
        return Ok(());
    }
    raum_core::atomic_write(path, bytes).map_err(std::io::Error::other)
}

/// Write the tap script, the user's own status-line command and the
/// `--settings` overlay. Returns the overlay path.
fn install_claude_tap() -> std::io::Result<PathBuf> {
    let dir = usage_dir();
    let tap = dir.join(TAP_SCRIPT);
    let inner = dir.join(INNER_SCRIPT);
    let overlay = dir.join(OVERLAY_SETTINGS);
    let user = claude_config_dir()
        .and_then(|d| std::fs::read(d.join("settings.json")).ok())
        .and_then(|raw| user_status_line(&raw));
    let padding = user.as_ref().and_then(|(_, p)| *p);
    // An empty inner script means "no user status line" — the tap prints
    // nothing, exactly as Claude Code would without one.
    let inner_body = user.map(|(cmd, _)| format!("{cmd}\n")).unwrap_or_default();
    write_if_changed(&inner, inner_body.as_bytes())?;
    write_if_changed(&tap, tap_script(&tap_dir(), &inner).as_bytes())?;
    write_if_changed(&overlay, overlay_settings(&tap, padding).as_bytes())?;
    Ok(overlay)
}

/// Wrap a harness launch command: Claude Code panes get the status-line
/// overlay when `[usage]` tracking and `claude_statusline` are on. Any
/// failure leaves the command untouched — usage must never block a launch.
pub(crate) fn claude_overlay(
    state: &AppHandleState,
    kind: AgentKind,
    command: Option<String>,
) -> Option<String> {
    let command = command?;
    if kind != AgentKind::ClaudeCode {
        return Some(command);
    }
    let usage = state
        .config_store
        .lock()
        .ok()
        .and_then(|s| s.read_config().ok())
        .map(|c| c.usage)
        .unwrap_or_default();
    if !(usage.enabled && usage.claude_statusline) {
        return Some(command);
    }
    match install_claude_tap() {
        Ok(overlay) => Some(inject_settings_flag(&command, &overlay)),
        Err(e) => {
            warn!(error = %e, "usage: status-line tap not installed; launching without it");
            Some(command)
        }
    }
}

/// Register the service and its focus hook. Called once from `.setup`.
pub fn bootstrap(app: &mut tauri::App) {
    let service = UsageService::new(app.handle().clone());
    app.manage(service.clone());
    if let Some(win) = app.get_webview_window("main") {
        win.on_window_event(move |event| {
            if let tauri::WindowEvent::Focused(focused) = event {
                service.set_focused(*focused);
            }
        });
    } else {
        warn!("usage: main window not found; refresh runs unfocused-gated only by timer");
    }
}

/// The current usage report. Starts the background refresh on first call;
/// returns the cached report when there is one for the same calendar.
/// `utc_offset_minutes` is local time minus UTC now
/// (`-new Date().getTimezoneOffset()`); `utc_offsets` the
/// `[from unix ms, offset minutes]` transitions around now, so "today" and
/// the daily buckets follow local dates across a daylight-saving change.
#[tauri::command]
pub async fn usage_report(
    service: tauri::State<'_, UsageService>,
    utc_offset_minutes: Option<i32>,
    utc_offsets: Option<Vec<(i64, i32)>>,
) -> Result<UsageReport, String> {
    let offset_changed = service.set_clock(utc_offset_minutes, utc_offsets);
    service.ensure_started();
    if !offset_changed && let Some(report) = service.cached() {
        return Ok(report);
    }
    // The last run's report, at once; the first pass follows with
    // `usage-changed` (it reads a week of transcripts).
    if let Some(report) = service.restore_snapshot() {
        service.spawn_pass();
        return Ok(report);
    }
    // Answer from local files now; the loop runs the live readers right
    // after and pushes the exact figures with `usage-changed`.
    let report = service.pass(None).await;
    service.inner.wake.notify_one();
    report
}

/// Force a pass now (the readout's refresh affordance).
#[tauri::command]
pub async fn usage_refresh(
    service: tauri::State<'_, UsageService>,
    utc_offset_minutes: Option<i32>,
    utc_offsets: Option<Vec<(i64, i32)>>,
) -> Result<UsageReport, String> {
    service.set_clock(utc_offset_minutes, utc_offsets);
    service.ensure_started();
    service.refresh_with(true).await
}

/// Persist `[usage]` (budgets, warn threshold, master switch, price
/// overrides) and return a report re-evaluated against it.
#[tauri::command]
pub async fn config_set_usage(
    state: tauri::State<'_, AppHandleState>,
    service: tauri::State<'_, UsageService>,
    mut usage: UsageConfig,
) -> Result<UsageReport, String> {
    usage.sanitize();
    {
        let store = state.config_store.lock().map_err(|e| e.to_string())?;
        let mut cfg: Config = store.read_config().map_err(|e| e.to_string())?;
        if cfg.usage != usage {
            cfg.usage = usage;
            store.write_config(&cfg).map_err(|e| e.to_string())?;
        }
    }
    service.ensure_started();
    // Re-aggregate against the new budgets without the live readers (a due
    // Claude probe takes up to 90 s), and without waiting for one the loop
    // may be running: they have their own gate. The loop runs the due
    // readers right after (a switched-on reader starts there).
    let report = service.pass(None).await;
    service.inner.wake.notify_one();
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_live_data_appended_before_the_compute_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("readings.json");
        let mut log = ReadingLog {
            dirty: true,
            codex_readings: parse_codex_rate_limits(
                &serde_json::json!({"rateLimits": {"individualLimit": {"used": 5, "limit": 20}}}),
                1000,
            )
            .readings,
            probe_runs: vec![ProbeRun {
                at_ms: 1000,
                tokens: 10,
                cost_usd: 0.02,
            }],
            ..ReadingLog::default()
        };
        assert_eq!(log.codex_readings.len(), 1);
        let before = log.clone();
        persist_log(&mut log, &before, &path);
        assert!(!log.dirty);
        let saved: ReadingLog = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved, log);
    }

    #[test]
    fn a_live_harness_completion_refreshes_usage() {
        let mut event = AgentStateChanged {
            session_id: raum_core::agent::SessionId::new("test"),
            harness: AgentKind::ClaudeCode,
            from: AgentState::Working,
            to: AgentState::Completed,
            reliability: raum_core::harness::Reliability::Deterministic,
            seeded: false,
        };
        assert!(is_usage_turn_end(&event));
        event.harness = AgentKind::Codex;
        assert!(is_usage_turn_end(&event));
        event.seeded = true;
        assert!(!is_usage_turn_end(&event));
        event.seeded = false;
        event.harness = AgentKind::Shell;
        assert!(!is_usage_turn_end(&event));
    }

    #[test]
    fn a_saved_report_stands_in_only_while_recent_and_on_the_same_day() {
        let clock = LocalClock::fixed(60);
        let at = |raw: &str| raum_core::usage::time::parse_rfc3339_ms(raw).unwrap();
        let report = |generated_at_ms: i64, utc_offset_minutes: i32| UsageReport {
            generated_at_ms,
            enabled: true,
            warn_percent: 80,
            utc_offset_minutes,
            harnesses: Vec::new(),
            chats: Vec::new(),
        };
        let min = 60_000;
        // 12:00 local.
        let noon = at("2026-12-04T11:00:00Z");
        assert!(snapshot_usable(&report(noon - 10 * min, 60), &clock, noon));
        assert!(!snapshot_usable(&report(noon - 61 * min, 60), &clock, noon));
        // Saved "later" than now: the system clock moved back.
        assert!(!snapshot_usable(&report(noon + min, 60), &clock, noon));
        // Saved under another UTC offset.
        assert!(!snapshot_usable(&report(noon - min, 120), &clock, noon));
        // 00:10 local: twenty minutes old, but its "today" was yesterday.
        let after_midnight = at("2026-12-04T23:10:00Z");
        assert!(!snapshot_usable(
            &report(after_midnight - 20 * min, 60),
            &clock,
            after_midnight
        ));
        assert!(snapshot_usable(
            &report(after_midnight - 5 * min, 60),
            &clock,
            after_midnight
        ));
    }

    #[test]
    fn live_reader_scheduling() {
        let min = 60_000;
        // Interval respected unless asked for explicitly.
        assert!(!due(0, 9 * min, 10 * min, false));
        assert!(due(0, 10 * min, 10 * min, false));
        // A manual refresh still waits a minute between runs.
        assert!(!due(0, 30_000, 10 * min, true));
        assert!(due(0, min, 10 * min, true));
    }

    #[test]
    fn codex_billing_from_the_app_server() {
        // The shape observed on a credit-billed workspace.
        let v: serde_json::Value = serde_json::json!({"rateLimits":{
            "primary":null,"secondary":null,
            "credits":{"hasCredits":true,"unlimited":false,"balance":"492.53467404842377"},
            "individualLimit":{"limit":"500.00","used":"7.465325951576233","remainingPercent":99,"resetsAt":1_798_761_600},
            "planType":"ent26"}});
        let b = codex_live_billing(&parse_codex_rate_limits(&v, 0));
        assert_eq!(b.mode, BillingMode::Credits);
        assert_eq!(b.plan.as_deref(), Some("ent26"));
        assert!((b.credits_balance.unwrap() - 492.53).abs() < 0.01);

        let plan: serde_json::Value = serde_json::json!({"rateLimits":{
            "primary":{"usedPercent":40,"windowDurationMins":300,"resetsAt":1_796_137_200},
            "secondary":null,"credits":null,"planType":"plus"}});
        let b = codex_live_billing(&parse_codex_rate_limits(&plan, 0));
        assert_eq!(b.mode, BillingMode::Subscription);
        assert_eq!(b.credits_balance, None);
    }

    #[test]
    fn repo_root_walks_up_to_the_nearest_git() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let nested = repo.join("src/deep");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        let canonical = std::fs::canonicalize(&repo).unwrap();
        assert_eq!(repo_root_of(&nested), Some(canonical.clone()));

        // A linked worktree points back at the main repository.
        let wt = dir.path().join("wt");
        std::fs::create_dir_all(repo.join(".git/worktrees/wt")).unwrap();
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}/.git/worktrees/wt\n", repo.display()),
        )
        .unwrap();
        assert_eq!(repo_root_of(&wt.join("x")), Some(canonical));
        assert_eq!(repo_root_of(Path::new("/definitely/not/a/repo")), None);
    }
}
