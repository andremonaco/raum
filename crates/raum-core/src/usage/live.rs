//! Exact plan-limit readings, obtained on demand from the harness binaries.
//!
//! Neither source makes raum talk to a provider: the harness binary does the
//! request with its own credentials, exactly as it does for every prompt.
//!
//! **Claude Code — `rate_limit_event`.** A headless run
//! (`claude -p … --output-format stream-json --verbose`) prints, after the
//! assistant message, a line
//! `{"type":"rate_limit_event","rate_limit_info":{"status","resetsAt",
//! "rateLimitType","unifiedWindows":{"seven_day":{"utilization":0.29,
//! "resetsAt":…,"status":…}}},"written_at":…}` built from the API's own
//! rate-limit headers. raum's probe is the smallest such run: Haiku, a
//! one-line system prompt, no tools, no MCP servers, hooks disabled, no
//! session file — about 700 tokens (≈ $0.0002 at list price) on the machine
//! it was built on. `system/init` carries `apiKeySource` (`none` for a
//! claude.ai login), which tells subscription from API key. Any other code
//! that already runs headless Claude can hand its events to
//! [`record_claude_rate_limit`] for a free reading.
//!
//! **Codex — `codex app-server`.** JSON-RPC over stdio: `initialize`, the
//! `initialized` notification, then `account/rateLimits/read`. The result
//! (`rateLimits`) has `primary` / `secondary` windows
//! (`usedPercent`, `windowDurationMins`, `resetsAt`), `credits`
//! (`hasCredits`, `unlimited`, `balance`), the spend-control
//! `individualLimit` (`limit`, `used`, `remainingPercent`, `resetsAt`) and
//! `planType`. Windows are classified by duration, not by slot name. The
//! method is marked experimental upstream; a rejected credential comes back
//! as a generic `-32603`. `accountId` is never read.

use std::ffi::OsStr;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::time::{MS_PER_HOUR, MS_PER_MINUTE, parse_rfc3339_ms};
use super::types::{PlanReading, PlanWindow, Usage};
use crate::agent::AgentKind;

/// Reading origins, shown next to a measured figure.
pub const ORIGIN_CLAUDE_PROBE: &str = "claude probe";
pub const ORIGIN_CLAUDE_EVENT: &str = "claude run";
pub const ORIGIN_STATUS_LINE: &str = "status line";
pub const ORIGIN_CODEX_APP_SERVER: &str = "codex app-server";
pub const ORIGIN_TRANSCRIPT: &str = "transcript";

/// Kind for a window of `minutes`: the 5-hour and weekly windows get the
/// same names on every harness so they read the same in the UI.
#[must_use]
pub fn window_kind(minutes: i64) -> String {
    match minutes {
        300 => "five_hour".to_string(),
        10_080 => "seven_day".to_string(),
        m => format!("window_{m}m"),
    }
}

fn epoch_ms(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_f64() {
        return Some(if n < 1e12 {
            (n * 1000.0) as i64
        } else {
            n as i64
        });
    }
    v.as_str().and_then(parse_rfc3339_ms)
}

fn utilization_percent(u: f64) -> f64 {
    if u <= 1.0 { u * 100.0 } else { u }
}

// ---------------------------------------------------------------------------
// Claude Code
// ---------------------------------------------------------------------------

/// Readings in a Claude `rate_limit_event`. Accepts the whole event line or
/// just its `rate_limit_info`. `fallback_observed_ms` is used when the event
/// carries no `written_at`.
///
/// Every `unifiedWindows` entry with a `utilization` is a reading; a
/// `rejected` status for a window `unifiedWindows` does not list is a 100 %
/// reading of it. Absent windows and `null` fields are skipped.
#[must_use]
pub fn parse_claude_rate_limit(
    event: &Value,
    fallback_observed_ms: i64,
    origin: &str,
) -> Vec<PlanReading> {
    let info = event.get("rate_limit_info").unwrap_or(event);
    let observed = event
        .get("written_at")
        .and_then(epoch_ms)
        .unwrap_or(fallback_observed_ms);
    let mut out = Vec::new();
    if let Some(windows) = info.get("unifiedWindows").and_then(Value::as_object) {
        for (kind, w) in windows {
            let Some(u) = w.get("utilization").and_then(Value::as_f64) else {
                continue;
            };
            out.push(PlanReading {
                first_observed_at_ms: None,
                kind: kind.clone(),
                used_percent: utilization_percent(u),
                resets_at_ms: w.get("resetsAt").and_then(epoch_ms),
                window_minutes: None,
                observed_at_ms: observed,
                origin: Some(origin.to_string()),
            });
        }
    }
    let status = info
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some(kind) = info.get("rateLimitType").and_then(Value::as_str)
        && matches!(status, "rejected" | "blocked")
        && kind != "overage"
        && !out.iter().any(|r| r.kind == kind)
    {
        out.push(PlanReading {
            first_observed_at_ms: None,
            kind: kind.to_string(),
            used_percent: 100.0,
            resets_at_ms: info.get("resetsAt").and_then(epoch_ms),
            window_minutes: None,
            observed_at_ms: observed,
            origin: Some(origin.to_string()),
        });
    }
    out
}

static RECORDED: Mutex<Vec<PlanReading>> = Mutex::new(Vec::new());

/// Hand raum a Claude `rate_limit_event` obtained elsewhere (any headless
/// `claude -p --output-format stream-json --verbose` run prints one per
/// response). Accepts the full event line or its `rate_limit_info`; other
/// lines are ignored. Returns `true` when at least one plan reading was
/// taken. The readings are picked up by the next usage refresh — no probe
/// needed while they keep coming.
pub fn record_claude_rate_limit(event: &Value) -> bool {
    let is_event = event.get("type").and_then(Value::as_str) == Some("rate_limit_event");
    let is_info = event.get("unifiedWindows").is_some() || event.get("rateLimitType").is_some();
    if !is_event && !is_info {
        return false;
    }
    let readings = parse_claude_rate_limit(event, super::time::now_ms(), ORIGIN_CLAUDE_EVENT);
    if readings.is_empty() {
        return false;
    }
    let mut inbox = RECORDED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Bounded: a refresh drains it; a feature that records without a
    // running refresh loop must not grow it forever.
    let len = inbox.len();
    let overflow = (len + readings.len()).saturating_sub(1024).min(len);
    inbox.drain(..overflow);
    inbox.extend(readings);
    true
}

/// Take everything [`record_claude_rate_limit`] collected since the last call.
pub fn drain_recorded_claude_readings() -> Vec<PlanReading> {
    std::mem::take(
        &mut *RECORDED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

/// The fullest measured plan window per harness, as the last usage refresh
/// saw it.
static PLAN_BOARD: Mutex<Vec<(AgentKind, PlanWindow)>> = Mutex::new(Vec::new());

/// Publish a harness's fullest measured plan window, so code outside the
/// usage service (doppel pacing its background work and saying what share
/// of the window it used) can read it without a handle on the service.
/// `None`, or a window without a reading time, withdraws it.
pub fn publish_plan_use(kind: AgentKind, window: Option<PlanWindow>) {
    let mut board = PLAN_BOARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    board.retain(|(k, _)| *k != kind);
    if let Some(window) = window.filter(|w| w.observed_at_ms.is_some()) {
        board.push((kind, window));
    }
}

/// The last published plan window of `kind`, unless it was observed more
/// than `max_age_ms` before `now_ms`.
#[must_use]
pub fn latest_plan_window(kind: AgentKind, now_ms: i64, max_age_ms: i64) -> Option<PlanWindow> {
    PLAN_BOARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(k, w)| {
            *k == kind
                && w.observed_at_ms
                    .is_some_and(|at| now_ms.saturating_sub(at) <= max_age_ms)
        })
        .map(|(_, w)| w.clone())
}

/// How full that window is, in percent.
#[must_use]
pub fn latest_plan_use(kind: AgentKind, now_ms: i64, max_age_ms: i64) -> Option<f64> {
    latest_plan_window(kind, now_ms, max_age_ms).map(|w| w.used_percent)
}

/// The model of each harness's newest call the last usage refresh saw.
static MODEL_BOARD: Mutex<Vec<(AgentKind, String)>> = Mutex::new(Vec::new());

/// Publish the model the user's own sessions on a harness ran last, so a
/// run that was not given a model and whose harness does not say which it
/// used can still be priced. `None` withdraws it.
pub fn publish_latest_model(kind: AgentKind, model: Option<String>) {
    let mut board = MODEL_BOARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    board.retain(|(k, _)| *k != kind);
    if let Some(model) = model.filter(|m| !m.trim().is_empty()) {
        board.push((kind, model));
    }
}

/// The last published model of `kind`.
#[must_use]
pub fn latest_model(kind: AgentKind) -> Option<String> {
    MODEL_BOARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, m)| m.clone())
}

/// The probe's prompt, piped on stdin.
pub const CLAUDE_PROBE_PROMPT: &str = "Reply with: ok";

/// Arguments for the smallest headless Claude Code run that still reaches
/// the API (and so returns a `rate_limit_event`).
#[must_use]
pub fn claude_probe_args() -> Vec<&'static str> {
    vec![
        "-p",
        "--model",
        "claude-haiku-5-5",
        "--system-prompt",
        "Be brief.",
        "--tools",
        "",
        "--no-session-persistence",
        "--strict-mcp-config",
        "--settings",
        r#"{"disableAllHooks":true}"#,
        "--output-format",
        "stream-json",
        "--verbose",
    ]
}

/// What a probe run reported.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClaudeProbeOutcome {
    pub readings: Vec<PlanReading>,
    /// The probe's own tokens (it writes no transcript, so this is the only
    /// place they are counted).
    pub usage: Option<Usage>,
    /// Claude Code's own cost figure for the run (list prices).
    pub cost_usd: Option<f64>,
    /// `system/init.apiKeySource`: `none` for a claude.ai login.
    pub api_key_source: Option<String>,
    /// A `rate_limit_event` line was seen at all.
    pub saw_rate_limit_event: bool,
}

/// Parse the probe's stream-json stdout.
#[must_use]
pub fn parse_claude_probe_output(stdout: &str, now_ms: i64) -> ClaudeProbeOutcome {
    let mut out = ClaudeProbeOutcome::default();
    for line in stdout.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("system") if v.get("subtype").and_then(Value::as_str) == Some("init") => {
                out.api_key_source = v
                    .get("apiKeySource")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            Some("rate_limit_event") => {
                out.saw_rate_limit_event = true;
                out.readings
                    .extend(parse_claude_rate_limit(&v, now_ms, ORIGIN_CLAUDE_PROBE));
            }
            Some("result") => {
                out.cost_usd = v.get("total_cost_usd").and_then(Value::as_f64);
                if let Some(u) = v.get("usage") {
                    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                    out.usage = Some(Usage {
                        timestamp_ms: now_ms,
                        model: None,
                        input_tokens: n("input_tokens"),
                        output_tokens: n("output_tokens"),
                        cache_read_tokens: n("cache_read_input_tokens"),
                        cache_write_tokens: n("cache_creation_input_tokens"),
                        cache_write_1h_tokens: u
                            .pointer("/cache_creation/ephemeral_1h_input_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        cost_usd: out.cost_usd,
                        dedupe_key: None,
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// Run the probe. `program` is normally `claude`; the environment loses
/// raum's pane variables so raum's own hooks never see the run.
pub async fn run_claude_probe(
    program: &OsStr,
    cwd: &std::path::Path,
    timeout: Duration,
) -> Result<ClaudeProbeOutcome, String> {
    let mut child = tokio::process::Command::new(program)
        .args(claude_probe_args())
        .current_dir(cwd)
        .env_remove("RAUM_SESSION")
        .env_remove("RAUM_EVENT_SOCK")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("claude probe: spawn failed: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(CLAUDE_PROBE_PROMPT.as_bytes())
            .await
            .map_err(|e| format!("claude probe: stdin: {e}"))?;
    }
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| "claude probe: timed out".to_string())?
        .map_err(|e| format!("claude probe: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let outcome = parse_claude_probe_output(&stdout, super::time::now_ms());
    if !output.status.success() && !outcome.saw_rate_limit_event {
        return Err(format!(
            "claude probe exited with {}",
            output.status.code().unwrap_or(-1)
        ));
    }
    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Codex
// ---------------------------------------------------------------------------

/// Spend-control limit (`individualLimit`): exact used / limit.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexSpendLimit {
    pub limit: f64,
    pub used: f64,
    pub remaining_percent: Option<f64>,
    pub resets_at_ms: Option<i64>,
}

/// What `account/rateLimits/read` reported, without the account id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CodexRateLimits {
    pub readings: Vec<PlanReading>,
    pub plan: Option<String>,
    pub has_credits: Option<bool>,
    pub unlimited_credits: Option<bool>,
    pub credits_balance: Option<f64>,
    pub spend: Option<CodexSpendLimit>,
    pub limit_reached: Option<String>,
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Parse an `account/rateLimits/read` result (the `result` object).
#[must_use]
pub fn parse_codex_rate_limits(result: &Value, now_ms: i64) -> CodexRateLimits {
    let Some(rl) = result.get("rateLimits").filter(|v| v.is_object()) else {
        return CodexRateLimits::default();
    };
    let mut out = CodexRateLimits {
        plan: rl
            .get("planType")
            .and_then(Value::as_str)
            .map(str::to_string),
        has_credits: rl.pointer("/credits/hasCredits").and_then(Value::as_bool),
        unlimited_credits: rl.pointer("/credits/unlimited").and_then(Value::as_bool),
        credits_balance: rl.pointer("/credits/balance").and_then(num),
        limit_reached: rl
            .get("rateLimitReachedType")
            .and_then(Value::as_str)
            .map(str::to_string),
        ..CodexRateLimits::default()
    };
    for slot in ["primary", "secondary"] {
        let Some(w) = rl.get(slot).filter(|w| w.is_object()) else {
            continue;
        };
        let Some(pct) = w.get("usedPercent").and_then(Value::as_f64) else {
            continue;
        };
        let minutes = w.get("windowDurationMins").and_then(Value::as_i64);
        out.readings.push(PlanReading {
            first_observed_at_ms: None,
            kind: minutes.map_or_else(|| slot.to_string(), window_kind),
            used_percent: pct,
            resets_at_ms: w.get("resetsAt").and_then(epoch_ms),
            window_minutes: minutes,
            observed_at_ms: now_ms,
            origin: Some(ORIGIN_CODEX_APP_SERVER.to_string()),
        });
    }
    if let Some(s) = rl.get("individualLimit").filter(|s| s.is_object()) {
        let limit = s.get("limit").and_then(num);
        let used = s.get("used").and_then(num);
        let remaining = s.get("remainingPercent").and_then(Value::as_f64);
        let resets = s.get("resetsAt").and_then(epoch_ms);
        if let (Some(limit), Some(used)) = (limit, used) {
            out.spend = Some(CodexSpendLimit {
                limit,
                used,
                remaining_percent: remaining,
                resets_at_ms: resets,
            });
        }
        // Prefer the exact used/limit over the rounded remaining percent.
        let pct = match (limit, used) {
            (Some(l), Some(u)) if l > 0.0 => Some(u / l * 100.0),
            _ => remaining.map(|r| (100.0 - r).max(0.0)),
        };
        if let Some(pct) = pct {
            out.readings.push(PlanReading {
                first_observed_at_ms: None,
                kind: "spend_limit".to_string(),
                used_percent: pct,
                resets_at_ms: resets,
                window_minutes: None,
                observed_at_ms: now_ms,
                origin: Some(ORIGIN_CODEX_APP_SERVER.to_string()),
            });
        }
    }
    out
}

/// The three JSON-RPC messages, one per line.
#[must_use]
pub fn codex_rpc_requests() -> [String; 3] {
    [
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize",
            "params":{"clientInfo":{"name":"raum","title":"raum","version":env!("CARGO_PKG_VERSION")}}})
        .to_string(),
        serde_json::json!({"jsonrpc":"2.0","method":"initialized","params":{}}).to_string(),
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"account/rateLimits/read","params":null})
            .to_string(),
    ]
}

/// Run `program args…` (normally `codex app-server`), do the exchange and
/// return the `account/rateLimits/read` result. Notifications in between
/// are skipped; a JSON-RPC error becomes `Err`.
pub async fn read_codex_rate_limits<I, S>(
    program: &OsStr,
    args: I,
    timeout: Duration,
) -> Result<Value, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut child = tokio::process::Command::new(program)
        .args(args)
        .env_remove("RAUM_SESSION")
        .env_remove("RAUM_EVENT_SOCK")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("codex app-server: spawn failed: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("codex app-server: no stdin")?;
    let stdout = child.stdout.take().ok_or("codex app-server: no stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let [init, initialized, read] = codex_rpc_requests();

    let exchange = async {
        let write = |s: String| format!("{s}\n");
        stdin
            .write_all(write(init).as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        wait_for_id(&mut lines, 1).await?;
        stdin
            .write_all(write(initialized).as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        stdin
            .write_all(write(read).as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        stdin.flush().await.map_err(|e| e.to_string())?;
        wait_for_id(&mut lines, 2).await
    };
    let result = tokio::time::timeout(timeout, exchange)
        .await
        .map_err(|_| "codex app-server: timed out".to_string())?;
    let _ = child.start_kill();
    result.map_err(|e| format!("codex app-server: {e}"))
}

async fn wait_for_id<R>(lines: &mut tokio::io::Lines<R>, id: i64) -> Result<Value, String>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if v.get("id").and_then(Value::as_i64) != Some(id) {
            continue;
        }
        if let Some(err) = v.get("error") {
            let code = err.get("code").and_then(Value::as_i64).unwrap_or(0);
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("error");
            return Err(format!("rpc error {code}: {msg}"));
        }
        return Ok(v.get("result").cloned().unwrap_or(Value::Null));
    }
    Err("closed before replying".to_string())
}

/// Default probe intervals.
pub const DEFAULT_CLAUDE_PROBE_MINUTES: u32 = 10;
pub const DEFAULT_CODEX_READ_MINUTES: u32 = 3;
/// Floor for a manually requested probe, whatever the interval.
pub const MIN_MANUAL_PROBE_MS: i64 = MS_PER_MINUTE;
/// Readings this old no longer stop a probe from running.
pub const STALE_READING_MS: i64 = MS_PER_HOUR;

#[cfg(test)]
#[allow(clippy::unreadable_literal)] // fixtures mirror the wire format
mod tests {
    use super::*;

    #[test]
    fn published_plan_use_is_per_harness_and_expires() {
        // OpenCode has no plan windows of its own, so no other test publishes it.
        let kind = AgentKind::OpenCode;
        let window = PlanWindow {
            kind: "five_hour".into(),
            label: "5h".into(),
            used_percent: 62.0,
            source: super::super::types::ReadingSource::Measured,
            basis: String::new(),
            resets_at_ms: Some(9_000),
            window_start_ms: Some(500),
            observed_at_ms: Some(1_000),
            origin: None,
            burn_percent_per_hour: None,
            runs_out_at_ms: None,
            usd_per_percent: Some(0.4),
            calibration_samples: 3,
        };
        assert_eq!(latest_plan_use(kind, 1_000, 500), None);
        publish_plan_use(kind, Some(window.clone()));
        assert_eq!(latest_plan_use(kind, 1_400, 500), Some(62.0));
        assert_eq!(latest_plan_window(kind, 1_400, 500), Some(window.clone()));
        assert_eq!(latest_plan_use(kind, 1_600, 500), None, "too old");
        assert_eq!(latest_plan_use(AgentKind::Shell, 1_400, 500), None);
        publish_plan_use(kind, None);
        assert_eq!(latest_plan_use(kind, 1_400, 500), None);
        // The newest model, per harness.
        assert_eq!(latest_model(kind), None);
        publish_latest_model(kind, Some("gpt-6.2-sol".into()));
        assert_eq!(latest_model(kind).as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(latest_model(AgentKind::Shell), None);
        publish_latest_model(kind, Some(" ".into()));
        assert_eq!(latest_model(kind), None);
        // A window nobody measured is not published.
        publish_plan_use(
            kind,
            Some(PlanWindow {
                observed_at_ms: None,
                ..window
            }),
        );
        assert_eq!(latest_plan_window(kind, 1_400, 500), None);
    }

    /// The exact line observed from Claude Code 2.1.333 (Max plan).
    const EVENT: &str = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":1796263200,"rateLimitType":"seven_day","overageStatus":"rejected","overageDisabledReason":"org_level_disabled","isUsingOverage":false,"unifiedWindows":{"seven_day":{"utilization":0.29,"resetsAt":1796263200,"status":"allowed"}}},"uuid":"df667393","session_id":"03e7143f","written_at":"2026-12-01T13:05:16.278Z"}"#;

    #[test]
    fn parses_the_real_claude_event() {
        let v: Value = serde_json::from_str(EVENT).unwrap();
        let r = parse_claude_rate_limit(&v, 0, ORIGIN_CLAUDE_PROBE);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].kind, "seven_day");
        assert!((r[0].used_percent - 29.0).abs() < 1e-9);
        assert_eq!(r[0].resets_at_ms, Some(1_796_263_200_000));
        assert_eq!(
            r[0].observed_at_ms,
            parse_rfc3339_ms("2026-12-01T13:05:16.278Z").unwrap()
        );
        assert_eq!(r[0].origin.as_deref(), Some(ORIGIN_CLAUDE_PROBE));
        // `rate_limit_info` alone works too.
        assert_eq!(
            parse_claude_rate_limit(&v["rate_limit_info"], 7, "x").len(),
            1
        );
    }

    #[test]
    fn five_hour_window_null_fields_and_rejections() {
        let both = serde_json::json!({"rate_limit_info":{"status":"allowed_warning","rateLimitType":"five_hour",
            "unifiedWindows":{"five_hour":{"utilization":0.91,"resetsAt":1796130000},
                              "seven_day":{"utilization":null,"resetsAt":null}}}});
        let r = parse_claude_rate_limit(&both, 5, "x");
        assert_eq!(r.len(), 1, "null utilisation is skipped");
        assert_eq!(r[0].kind, "five_hour");
        assert_eq!(r[0].observed_at_ms, 5, "no written_at → fallback");
        // A rejection without unifiedWindows is a 100 % reading.
        let hit = serde_json::json!({"status":"rejected","rateLimitType":"five_hour","resetsAt":1796130000});
        let r = parse_claude_rate_limit(&hit, 0, "x");
        assert!((r[0].used_percent - 100.0).abs() < 1e-9);
        // Nothing usable (e.g. an API-key session, if it emitted anything).
        assert!(
            parse_claude_rate_limit(&serde_json::json!({"status":"allowed"}), 0, "x").is_empty()
        );
    }

    #[test]
    fn probe_output_carries_readings_usage_and_login_kind() {
        let stdout = [
            r#"{"type":"system","subtype":"init","apiKeySource":"none","model":"claude-haiku-5-5","mcp_servers":[]}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"ok"}]}}"#,
            EVENT,
            r#"{"type":"result","subtype":"success","total_cost_usd":0.0001539,"usage":{"input_tokens":2,"output_tokens":53,"cache_creation_input_tokens":636,"cache_read_input_tokens":0,"cache_creation":{"ephemeral_1h_input_tokens":636}}}"#,
            "not json",
        ]
        .join("\n");
        let o = parse_claude_probe_output(&stdout, 42);
        assert!(o.saw_rate_limit_event);
        assert_eq!(o.readings.len(), 1);
        assert_eq!(o.api_key_source.as_deref(), Some("none"));
        assert_eq!(o.cost_usd, Some(0.000_153_9));
        let u = o.usage.unwrap();
        assert_eq!(u.total_tokens(), 691);
        assert_eq!(u.cache_write_1h_tokens, 636);
        // An API-key login: no event.
        let api = r#"{"type":"system","subtype":"init","apiKeySource":"ANTHROPIC_API_KEY"}"#;
        let o = parse_claude_probe_output(api, 0);
        assert!(!o.saw_rate_limit_event);
        assert_eq!(o.api_key_source.as_deref(), Some("ANTHROPIC_API_KEY"));
    }

    #[test]
    fn recorded_events_are_drained_once() {
        let _ = drain_recorded_claude_readings();
        let v: Value = serde_json::from_str(EVENT).unwrap();
        assert!(record_claude_rate_limit(&v));
        assert!(!record_claude_rate_limit(
            &serde_json::json!({"type":"assistant"})
        ));
        let got = drain_recorded_claude_readings();
        assert!(
            got.iter()
                .any(|r| r.origin.as_deref() == Some(ORIGIN_CLAUDE_EVENT))
        );
        assert!(drain_recorded_claude_readings().is_empty());
    }

    /// The exact result observed on this machine (credit-billed workspace),
    /// account id removed.
    const CODEX_CREDITS: &str = r#"{"ordinaryUsageAllowed":null,"rateLimits":{"limitId":"codex","limitName":null,"normalModelSlug":null,"primary":null,"secondary":null,"credits":{"hasCredits":true,"unlimited":false,"balance":"492.53467404842377"},"individualLimit":{"limit":"500.00","used":"7.465325951576233","remainingPercent":99,"resetsAt":1798761600},"spendControlReached":false,"planType":"ent26","rateLimitReachedType":null},"rateLimitResetCredits":{"availableCount":0,"credits":[]},"rateLimitUpsell":null}"#;

    #[test]
    fn parses_the_real_codex_credits_result() {
        let v: Value = serde_json::from_str(CODEX_CREDITS).unwrap();
        let r = parse_codex_rate_limits(&v, 9);
        assert_eq!(r.plan.as_deref(), Some("ent26"));
        assert_eq!(r.has_credits, Some(true));
        assert!((r.credits_balance.unwrap() - 492.534_674).abs() < 1e-6);
        let spend = r.spend.clone().unwrap();
        assert!((spend.limit - 500.0).abs() < 1e-9);
        assert_eq!(spend.resets_at_ms, Some(1_798_761_600_000));
        assert_eq!(r.readings.len(), 1);
        assert_eq!(r.readings[0].kind, "spend_limit");
        assert!((r.readings[0].used_percent - 1.493_065).abs() < 1e-5);
    }

    #[test]
    fn codex_plan_windows_are_classified_by_duration() {
        let v = serde_json::json!({"rateLimits":{
            "primary":{"usedPercent":12,"windowDurationMins":10080,"resetsAt":1796500000},
            "secondary":{"usedPercent":40,"windowDurationMins":300,"resetsAt":1796137200},
            "credits":null,"individualLimit":null,"planType":"plus"}});
        let r = parse_codex_rate_limits(&v, 0);
        let kinds: Vec<(&str, i64)> = r
            .readings
            .iter()
            .map(|x| (x.kind.as_str(), x.used_percent as i64))
            .collect();
        assert_eq!(kinds, [("seven_day", 12), ("five_hour", 40)]);
        assert_eq!(r.plan.as_deref(), Some("plus"));
        assert!(r.spend.is_none());
        assert!(
            parse_codex_rate_limits(&serde_json::json!({}), 0)
                .readings
                .is_empty()
        );
        assert_eq!(window_kind(45), "window_45m");
    }

    /// A fake app-server: answers `initialize`, emits a notification, then
    /// answers the read — or an error.
    fn fake_server(dir: &std::path::Path, read_reply: &str) -> std::path::PathBuf {
        let script = dir.join("fake-app-server.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nread line\necho '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"userAgent\":\"x\"}}}}'\n\
                 read line\nread line\n\
                 echo '{{\"jsonrpc\":\"2.0\",\"method\":\"remoteControl/status/changed\",\"params\":{{}}}}'\n\
                 echo '{read_reply}'\nsleep 5\n"
            ),
        )
        .unwrap();
        script
    }

    #[tokio::test]
    async fn json_rpc_exchange_against_a_fake_app_server() {
        let dir = tempfile::tempdir().unwrap();
        let reply = format!(r#"{{"jsonrpc":"2.0","id":2,"result":{CODEX_CREDITS}}}"#);
        let script = fake_server(dir.path(), &reply);
        let started = std::time::Instant::now();
        let result = read_codex_rate_limits(OsStr::new("sh"), [&script], Duration::from_secs(5))
            .await
            .unwrap();
        // Returns on the reply, not when the server exits.
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(
            parse_codex_rate_limits(&result, 0).plan.as_deref(),
            Some("ent26")
        );

        let err = r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"Internal error"}}"#;
        let script = fake_server(dir.path(), err);
        let e = read_codex_rate_limits(OsStr::new("sh"), [&script], Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(e.contains("-32603"), "{e}");

        // A server that never answers times out.
        let silent = dir.path().join("silent.sh");
        std::fs::write(&silent, "#!/bin/sh\nsleep 5\n").unwrap();
        let e = read_codex_rate_limits(OsStr::new("sh"), [&silent], Duration::from_millis(300))
            .await
            .unwrap_err();
        assert!(e.contains("timed out"), "{e}");
    }
}
