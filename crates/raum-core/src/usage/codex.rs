//! Codex rollout reader.
//!
//! Codex appends events to `~/.codex/sessions/<YYYY>/<MM>/<DD>/rollout-*.jsonl`
//! (and moves finished ones to `~/.codex/archived_sessions/`). Shapes verified
//! against real rollouts written by Codex 0.163–0.171:
//!
//! * `session_meta` (first line) — `payload.id` is the session id,
//!   `payload.cwd` the launch directory.
//! * `turn_context` — `payload.model` for the turns that follow.
//! * `event_msg` / `payload.type == "token_count"` — `payload.info` holds a
//!   **cumulative** `total_token_usage` and the per-turn `last_token_usage`
//!   (`input_tokens` *including* `cached_input_tokens`, `output_tokens`
//!   *including* `reasoning_output_tokens`, `cache_write_input_tokens`).
//!   Usage per turn is the delta of the cumulative total; a repeated event
//!   with an unchanged total adds nothing, and a total that went *down*
//!   (history rewritten) falls back to `last_token_usage`.
//! * The same event carries `payload.rate_limits`: `primary` / `secondary`
//!   windows `{used_percent, window_minutes, resets_at (unix s)}` (field
//!   names per the Apache-2.0 `codex-rs` protocol crate) and a spend-control
//!   `individual_limit`. On the machine this was built on both windows were
//!   always `null` (a business plan billed by credits), so the window parsing
//!   is tested against the documented shape only.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;

use super::live::{ORIGIN_TRANSCRIPT, window_kind};
use super::scan::{FileData, lenient_u64};
use super::time::parse_rfc3339_ms;
use super::types::{ContextFill, LimitObservation, PlanReading, ProviderLimit, Usage};

#[derive(Deserialize)]
struct Line {
    timestamp: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    payload: Option<Payload>,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    session_id: Option<String>,
    cwd: Option<String>,
    model: Option<String>,
    info: Option<TokenInfo>,
    rate_limits: Option<Value>,
}

#[derive(Deserialize)]
struct TokenInfo {
    total_token_usage: Option<RawTokens>,
    last_token_usage: Option<RawTokens>,
    model_context_window: Option<u64>,
}

/// Field names mirror Codex's `TokenUsage` JSON.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_field_names)]
struct RawTokens {
    #[serde(deserialize_with = "lenient_u64")]
    input_tokens: u64,
    #[serde(deserialize_with = "lenient_u64")]
    cached_input_tokens: u64,
    #[serde(deserialize_with = "lenient_u64")]
    cache_write_input_tokens: u64,
    #[serde(deserialize_with = "lenient_u64")]
    output_tokens: u64,
    #[serde(deserialize_with = "lenient_u64")]
    reasoning_output_tokens: u64,
    #[serde(deserialize_with = "lenient_u64")]
    total_tokens: u64,
}

impl RawTokens {
    /// Every counter at least as large as `prev`'s — a genuine continuation.
    fn covers(&self, prev: &RawTokens) -> bool {
        self.input_tokens >= prev.input_tokens
            && self.cached_input_tokens >= prev.cached_input_tokens
            && self.cache_write_input_tokens >= prev.cache_write_input_tokens
            && self.output_tokens >= prev.output_tokens
    }

    fn minus(&self, prev: &RawTokens) -> RawTokens {
        RawTokens {
            input_tokens: self.input_tokens - prev.input_tokens,
            cached_input_tokens: self.cached_input_tokens - prev.cached_input_tokens,
            cache_write_input_tokens: self.cache_write_input_tokens - prev.cache_write_input_tokens,
            output_tokens: self.output_tokens - prev.output_tokens,
            reasoning_output_tokens: self
                .reasoning_output_tokens
                .saturating_sub(prev.reasoning_output_tokens),
            total_tokens: self.total_tokens.saturating_sub(prev.total_tokens),
        }
    }
}

/// Per-file parser state: the previous cumulative total (for deltas) and the
/// model of the current turn.
#[derive(Debug, Default)]
pub(crate) struct CodexParser {
    prev_total: Option<RawTokens>,
    model: Option<Arc<str>>,
}

impl CodexParser {
    pub(crate) fn wants(line: &[u8]) -> bool {
        memchr::memmem::find(line, b"\"type\":\"token_count\"").is_some()
            || memchr::memmem::find(line, b"\"type\":\"turn_context\"").is_some()
            || memchr::memmem::find(line, b"\"type\":\"session_meta\"").is_some()
    }

    pub(crate) fn parse_line(&mut self, line: &[u8], data: &mut FileData) -> bool {
        let Ok(entry) = serde_json::from_slice::<Line>(line) else {
            return false;
        };
        let Some(payload) = entry.payload else {
            return true;
        };
        match entry.kind.as_deref() {
            Some("session_meta") => {
                // Forked rollouts can embed the parent's meta further down;
                // the first one names this file's session.
                if data.meta.session_id.is_none() {
                    data.meta.session_id = payload
                        .id
                        .as_deref()
                        .or(payload.session_id.as_deref())
                        .map(Arc::from);
                }
                if data.meta.cwd.is_none() {
                    data.meta.cwd = payload.cwd.as_deref().map(Arc::from);
                }
            }
            Some("turn_context") => {
                if let Some(model) = payload.model.as_deref() {
                    self.model = Some(data.intern_model(model));
                }
            }
            Some("event_msg") if payload.kind.as_deref() == Some("token_count") => {
                let Some(ts) = entry.timestamp.as_deref().and_then(parse_rfc3339_ms) else {
                    return true;
                };
                if let Some(rl) = payload.rate_limits.as_ref().filter(|v| v.is_object()) {
                    let limits = rate_limits(rl, ts);
                    for l in &limits {
                        if let Some(pct) = l.used_percent {
                            data.push_reading(PlanReading {
                                first_observed_at_ms: None,
                                kind: l.window_minutes.map_or_else(|| l.kind.clone(), window_kind),
                                used_percent: pct,
                                resets_at_ms: l.resets_at_ms,
                                window_minutes: l.window_minutes,
                                observed_at_ms: ts,
                                origin: Some(ORIGIN_TRANSCRIPT.to_string()),
                            });
                        }
                    }
                    data.observe_limit(LimitObservation {
                        observed_at_ms: ts,
                        limits,
                        plan: rl
                            .get("plan_type")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        has_credits: rl.pointer("/credits/has_credits").and_then(Value::as_bool),
                    });
                }
                if let Some(info) = payload.info {
                    self.on_tokens(ts, entry.timestamp.as_deref(), &info, data);
                }
            }
            _ => {}
        }
        true
    }

    fn on_tokens(&mut self, ts: i64, raw_ts: Option<&str>, info: &TokenInfo, data: &mut FileData) {
        let total = info.total_token_usage;
        let delta = match (self.prev_total, total) {
            (Some(prev), Some(total)) if total == prev => None,
            (Some(prev), Some(total)) if total.covers(&prev) => Some(total.minus(&prev)),
            _ => info.last_token_usage.or(total),
        };
        if total.is_some() {
            self.prev_total = total;
        }
        // What the model saw on the last call is what the context holds;
        // Codex's own "context left" uses total minus reasoning the same way.
        if let (Some(last), Some(window)) = (info.last_token_usage, info.model_context_window)
            && window > 0
        {
            let used = last
                .total_tokens
                .saturating_sub(last.reasoning_output_tokens);
            data.context = Some(ContextFill {
                used_tokens: used,
                window_tokens: window,
                used_percent: used as f64 / window as f64 * 100.0,
                estimated: false,
                observed_at_ms: ts,
            });
        }
        let Some(delta) = delta else {
            return;
        };
        // A forked or resumed-into-new-file session replays the parent's
        // events with their original timestamps and totals; that identity
        // lets the aggregation count them once.
        let dedupe_key = total.map(|t| {
            let mut h = std::hash::DefaultHasher::new();
            "codex".hash(&mut h);
            raw_ts.hash(&mut h);
            t.hash_tuple().hash(&mut h);
            h.finish()
        });
        let cache_read = delta.cached_input_tokens.min(delta.input_tokens);
        let cache_write = delta
            .cache_write_input_tokens
            .min(delta.input_tokens - cache_read);
        let usage = Usage {
            timestamp_ms: ts,
            model: self.model.clone(),
            input_tokens: delta.input_tokens - cache_read - cache_write,
            output_tokens: delta.output_tokens,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            cache_write_1h_tokens: 0,
            cost_usd: None,
            dedupe_key,
        };
        if usage.total_tokens() > 0 {
            data.record(usage);
        }
    }
}

impl RawTokens {
    fn hash_tuple(&self) -> (u64, u64, u64, u64) {
        (
            self.input_tokens,
            self.cached_input_tokens,
            self.output_tokens,
            self.total_tokens,
        )
    }
}

fn f64_field(v: &Value, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_f64))
}

/// `300` → `5h`, `10080` → `7d`.
pub(crate) fn window_label(minutes: i64) -> String {
    if minutes > 0 && minutes % 1440 == 0 {
        format!("{}d", minutes / 1440)
    } else if minutes > 0 && minutes % 60 == 0 {
        format!("{}h", minutes / 60)
    } else {
        format!("{minutes}m")
    }
}

/// Unix seconds (or, defensively, milliseconds) → milliseconds.
fn epoch_to_ms(v: f64) -> i64 {
    if v < 1e12 {
        (v * 1000.0) as i64
    } else {
        v as i64
    }
}

fn rate_limits(rl: &Value, observed_at_ms: i64) -> Vec<ProviderLimit> {
    let reached_type = rl.get("rate_limit_reached_type").and_then(Value::as_str);
    let mut out = Vec::new();
    for key in ["primary", "secondary"] {
        let Some(w) = rl.get(key).filter(|w| w.is_object()) else {
            continue;
        };
        let Some(used) = f64_field(w, &["used_percent", "usedPercent"]) else {
            continue;
        };
        let minutes = f64_field(
            w,
            &["window_minutes", "windowMinutes", "window_duration_mins"],
        )
        .map(|m| m as i64);
        let resets_at_ms = f64_field(w, &["resets_at", "resetsAt"])
            .map(epoch_to_ms)
            .or_else(|| {
                f64_field(w, &["resets_in_seconds"]).map(|s| observed_at_ms + (s * 1000.0) as i64)
            });
        out.push(ProviderLimit {
            label: minutes.map_or_else(|| key.to_string(), window_label),
            kind: key.to_string(),
            used_percent: Some(used),
            resets_at_ms,
            window_minutes: minutes,
            reached: used >= 100.0 || reached_type.is_some_and(|t| t.contains(key)),
            observed_at_ms,
        });
    }
    if let Some(spend) = rl.get("individual_limit").filter(|s| s.is_object())
        && let Some(remaining) = f64_field(spend, &["remaining_percent"])
    {
        let used = (100.0 - remaining).max(0.0);
        out.push(ProviderLimit {
            label: "spend".to_string(),
            kind: "spend_limit".to_string(),
            used_percent: Some(used),
            resets_at_ms: f64_field(spend, &["resets_at"]).map(epoch_to_ms),
            window_minutes: None,
            reached: used >= 100.0,
            observed_at_ms,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Trimmed copies of real Codex 0.166 rollout lines.
    const META: &str = r#"{"timestamp":"2026-12-01T10:26:50.613Z","type":"session_meta","payload":{"session_id":"01a23124-8d3b-7480-b54c-29170b44da8c","id":"01a23124-8d3b-7480-b54c-29170b44da8c","timestamp":"2026-12-01T10:26:50.418Z","cwd":"/Users/me/raum","originator":"codex_exec","cli_version":"0.166.0","base_instructions":"You are Codex…","model_provider":"openai"}}"#;
    const TURN: &str = r#"{"timestamp":"2026-12-01T10:26:51.000Z","type":"turn_context","payload":{"turn_id":"t1","cwd":"/Users/me/raum","approval_policy":"never","model":"gpt-6.2-sol"}}"#;
    const TC1: &str = r#"{"timestamp":"2026-12-01T10:26:55.696Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":20885,"cached_input_tokens":15232,"cache_write_input_tokens":0,"output_tokens":29,"reasoning_output_tokens":13,"total_tokens":20914},"last_token_usage":{"input_tokens":20885,"cached_input_tokens":15232,"cache_write_input_tokens":0,"output_tokens":29,"reasoning_output_tokens":13,"total_tokens":20914},"last_usage_includes_reasoning":true,"model_context_window":475000},"rate_limits":{"limit_id":"codex","limit_name":null,"primary":null,"secondary":null,"credits":{"has_credits":true,"unlimited":false,"balance":"0"},"individual_limit":null,"spend_control_reached":null,"plan_type":"business","rate_limit_reached_type":null}}}"#;
    // Same totals again (Codex re-emits token_count) → nothing new.
    const TC1_DUP: &str = r#"{"timestamp":"2026-12-01T10:26:55.900Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":20885,"cached_input_tokens":15232,"cache_write_input_tokens":0,"output_tokens":29,"reasoning_output_tokens":13,"total_tokens":20914},"last_token_usage":{"input_tokens":20885,"cached_input_tokens":15232,"cache_write_input_tokens":0,"output_tokens":29,"reasoning_output_tokens":13,"total_tokens":20914}},"rate_limits":null}}"#;
    const TC2: &str = r#"{"timestamp":"2026-12-01T10:27:10.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":45000,"cached_input_tokens":35000,"cache_write_input_tokens":0,"output_tokens":529,"reasoning_output_tokens":100,"total_tokens":45529},"last_token_usage":{"input_tokens":24115,"cached_input_tokens":19768,"cache_write_input_tokens":0,"output_tokens":500,"reasoning_output_tokens":87,"total_tokens":24615},"model_context_window":475000},"rate_limits":{"limit_id":"codex","primary":{"used_percent":42.5,"window_minutes":300,"resets_at":1796137200},"secondary":{"used_percent":101.0,"window_minutes":10080,"resets_at":1796500000},"individual_limit":{"limit":"100","used":"20","remaining_percent":80,"resets_at":1796600000},"plan_type":"pro","rate_limit_reached_type":null}}}"#;
    // Older Codex: relative reset time, null info (rate-limit-only event).
    const TC_OLD_LIMITS: &str = r#"{"timestamp":"2026-12-01T10:30:00.000Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"primary":{"used_percent":10.0,"window_minutes":300,"resets_in_seconds":600}}}}"#;
    const MESSAGE_MENTIONING_TOKEN_COUNT: &str = r#"{"timestamp":"2026-12-01T10:28:00.000Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"the \"type\":\"token_count\" event"}]}}"#;

    fn parse(lines: &[&str]) -> FileData {
        let mut parser = CodexParser::default();
        let mut data = FileData::default();
        for line in lines {
            if CodexParser::wants(line.as_bytes()) {
                assert!(parser.parse_line(line.as_bytes(), &mut data), "{line}");
            }
        }
        data
    }

    #[test]
    fn turns_cumulative_totals_into_deltas() {
        let data = parse(&[
            META,
            TURN,
            TC1,
            TC1_DUP,
            MESSAGE_MENTIONING_TOKEN_COUNT,
            TC2,
        ]);
        assert_eq!(
            data.meta.session_id.as_deref(),
            Some("01a23124-8d3b-7480-b54c-29170b44da8c")
        );
        assert_eq!(data.meta.cwd.as_deref(), Some("/Users/me/raum"));
        assert_eq!(data.events.len(), 2);
        let first = &data.events[0];
        assert_eq!(first.model.as_deref(), Some("gpt-6.2-sol"));
        // Cached tokens are split out of the input count.
        assert_eq!(first.input_tokens, 20_885 - 15_232);
        assert_eq!(first.cache_read_tokens, 15_232);
        assert_eq!(first.output_tokens, 29);
        assert_eq!(first.total_tokens(), 20_914);
        let second = &data.events[1];
        assert_eq!(second.cache_read_tokens, 35_000 - 15_232);
        assert_eq!(second.input_tokens, (45_000 - 20_885) - (35_000 - 15_232));
        assert_eq!(second.output_tokens, 500);
        // Sum of deltas equals the final cumulative total.
        let sum: u64 = data.events.iter().map(Usage::total_tokens).sum();
        assert_eq!(sum, 45_529);
        // Context after the last call: 24 615 total − 87 reasoning, of 475k.
        let ctx = data.context.unwrap();
        assert_eq!(ctx.used_tokens, 24_615 - 87);
        assert_eq!(ctx.window_tokens, 475_000);
        assert!(!ctx.estimated);
        assert_eq!(data.all_time.len(), 1);
        assert_eq!(data.all_time[0].total_tokens(), 45_529);
    }

    #[test]
    fn a_shrinking_total_falls_back_to_last_usage() {
        let shrunk = TC1
            .replace("\"total_tokens\":20914}", "\"total_tokens\":1}")
            .replacen("\"input_tokens\":20885", "\"input_tokens\":1", 1);
        let data = parse(&[TURN, TC2, &shrunk]);
        assert_eq!(data.events.len(), 2);
        // TC2 has no predecessor → its last_token_usage is used.
        assert_eq!(data.events[0].total_tokens(), 24_615);
        // The shrunk event's last_token_usage (unchanged in the fixture).
        assert_eq!(data.events[1].total_tokens(), 20_914);
    }

    #[test]
    fn reads_rate_limit_windows() {
        let data = parse(&[TC2]);
        let obs = data.limit.expect("rate limits");
        let labels: Vec<&str> = obs.limits.iter().map(|l| l.label.as_str()).collect();
        assert_eq!(labels, ["5h", "7d", "spend"]);
        let five = &obs.limits[0];
        assert_eq!(five.used_percent, Some(42.5));
        assert_eq!(five.resets_at_ms, Some(1_796_137_200_000));
        assert!(!five.reached);
        assert!(obs.limits[1].reached, "101 % is reached");
        assert_eq!(obs.limits[2].used_percent, Some(20.0));
        assert_eq!(obs.plan.as_deref(), Some("pro"));
        // Each window is also a plan reading.
        let kinds: Vec<&str> = data.readings.iter().map(|r| r.kind.as_str()).collect();
        assert_eq!(kinds, ["five_hour", "seven_day", "spend_limit"]);
        assert_eq!(data.readings[0].window_minutes, Some(300));
    }

    #[test]
    fn credits_plan_is_recorded() {
        let data = parse(&[TC1]);
        let obs = data.limit.unwrap();
        assert_eq!(obs.plan.as_deref(), Some("business"));
        assert_eq!(obs.has_credits, Some(true));
        assert!(data.readings.is_empty());
    }

    #[test]
    fn null_windows_yield_an_empty_observation() {
        let data = parse(&[TC1]);
        assert!(data.limit.expect("observation").limits.is_empty());
    }

    #[test]
    fn relative_reset_is_anchored_to_the_event() {
        let data = parse(&[TC_OLD_LIMITS]);
        assert!(data.events.is_empty());
        let limit = &data.limit.unwrap().limits[0];
        let observed = parse_rfc3339_ms("2026-12-01T10:30:00.000Z").unwrap();
        assert_eq!(limit.resets_at_ms, Some(observed + 600_000));
    }

    #[test]
    fn window_labels() {
        assert_eq!(window_label(300), "5h");
        assert_eq!(window_label(10_080), "7d");
        assert_eq!(window_label(1440), "1d");
        assert_eq!(window_label(45), "45m");
    }
}
