//! Claude Code transcript reader.
//!
//! Claude Code appends one JSON object per line to
//! `~/.claude/projects/<encoded-cwd>/<session-id>.jsonl`, and a sub-agent's
//! own conversation to `<session-id>/subagents/agent-<id>.jsonl` next to it.
//! Shapes verified against real files written by Claude Code 2.1.x:
//!
//! * `type: "assistant"` lines carry `message.usage` with `input_tokens`,
//!   `output_tokens` (thinking included), `cache_read_input_tokens`,
//!   `cache_creation_input_tokens` and the TTL split
//!   `cache_creation.ephemeral_{5m,1h}_input_tokens`, plus `message.model`,
//!   `message.id`, `requestId`, `timestamp`, `sessionId` and `cwd`.
//! * One API response is streamed into several lines (one per content block),
//!   each repeating the same usage — they are collapsed by
//!   `(message.id, requestId)`, the same key ccusage uses.
//! * When a plan limit rejects a request Claude Code stamps the line with
//!   `quotaLimits: {status, resetsAt (unix s), rateLimitType, …}`. That is
//!   the only provider-limit state the transcript exposes; there is no
//!   running percentage.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;

use super::scan::{FileData, lenient_u64};
use super::time::parse_rfc3339_ms;
use super::types::{ContextFill, LimitObservation, PlanReading, ProviderLimit, Usage};

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    cwd: Option<String>,
    #[serde(rename = "requestId")]
    request_id: Option<String>,
    message: Option<Message>,
    #[serde(rename = "quotaLimits")]
    quota_limits: Option<Value>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    model: Option<String>,
    usage: Option<RawUsage>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawUsage {
    #[serde(deserialize_with = "lenient_u64")]
    input_tokens: u64,
    #[serde(deserialize_with = "lenient_u64")]
    output_tokens: u64,
    #[serde(deserialize_with = "lenient_u64")]
    cache_creation_input_tokens: u64,
    #[serde(deserialize_with = "lenient_u64")]
    cache_read_input_tokens: u64,
    cache_creation: Option<CacheCreation>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CacheCreation {
    #[serde(deserialize_with = "lenient_u64")]
    ephemeral_1h_input_tokens: u64,
}

/// Per-file parser state.
#[derive(Debug, Default)]
pub(crate) struct ClaudeParser {
    /// `(message.id, requestId)` keys already counted in this file.
    seen: HashSet<u64>,
}

impl ClaudeParser {
    /// Cheap byte-level prefilter: only lines that can carry usage or a
    /// quota stamp are JSON-parsed. Transcripts are dominated by tool
    /// results and request blobs that never match.
    pub(crate) fn wants(line: &[u8]) -> bool {
        memchr::memmem::find(line, b"\"usage\"").is_some()
            || memchr::memmem::find(line, b"\"quotaLimits\":{").is_some()
    }

    /// Parse one line into `data`. Returns `false` when the line is not
    /// valid JSON (a torn trailing write), `true` otherwise.
    pub(crate) fn parse_line(&mut self, line: &[u8], data: &mut FileData) -> bool {
        let Ok(entry) = serde_json::from_slice::<Line>(line) else {
            return false;
        };
        if entry.kind.as_deref() != Some("assistant") {
            return true;
        }
        let Some(ts) = entry.timestamp.as_deref().and_then(parse_rfc3339_ms) else {
            return true;
        };
        if data.meta.session_id.is_none() {
            data.meta.session_id = entry.session_id.as_deref().map(Arc::from);
        }
        if data.meta.cwd.is_none() {
            data.meta.cwd = entry.cwd.as_deref().map(Arc::from);
        }
        if let Some(q) = entry.quota_limits.as_ref() {
            for reading in quota_readings(q, ts) {
                data.push_reading(reading);
            }
            if let Some(limit) = quota_limit(q, ts) {
                data.observe_limit(LimitObservation {
                    observed_at_ms: ts,
                    limits: vec![limit],
                    ..LimitObservation::default()
                });
            }
        }
        let Some(message) = entry.message else {
            return true;
        };
        let Some(raw) = message.usage else {
            return true;
        };
        let dedupe_key = message.id.as_deref().map(|id| {
            let mut h = std::hash::DefaultHasher::new();
            "claude".hash(&mut h);
            id.hash(&mut h);
            entry.request_id.hash(&mut h);
            h.finish()
        });
        if let Some(key) = dedupe_key
            && !self.seen.insert(key)
        {
            return true;
        }
        let usage = Usage {
            timestamp_ms: ts,
            model: message.model.as_deref().map(|m| data.intern_model(m)),
            input_tokens: raw.input_tokens,
            output_tokens: raw.output_tokens,
            cache_read_tokens: raw.cache_read_input_tokens,
            cache_write_tokens: raw.cache_creation_input_tokens,
            cache_write_1h_tokens: raw
                .cache_creation
                .map_or(0, |c| c.ephemeral_1h_input_tokens)
                .min(raw.cache_creation_input_tokens),
            cost_usd: None,
            dedupe_key,
        };
        // `<synthetic>` placeholders and API-error stubs carry all-zero usage.
        if usage.total_tokens() == 0 {
            return true;
        }
        // The prompt of this call is what the context window holds now.
        if !data.is_subagent {
            let used = usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens;
            // The transcript stores the API model id, never Claude Code's
            // `[1m]` alias: a prompt past 200K proves the 1M window.
            let mut window = context_window_tokens(usage.model.as_deref().unwrap_or_default());
            if used > window {
                window = window.max(1_000_000);
            }
            data.context = Some(ContextFill {
                used_tokens: used,
                window_tokens: window,
                used_percent: used as f64 / window as f64 * 100.0,
                estimated: true,
                observed_at_ms: ts,
            });
        }
        data.record(usage);
        true
    }
}

/// Context window of a Claude model, for when the status line is not
/// available. Current generation (5.x, and Opus 4.6+ / Sonnet 4.6) ships a
/// 1M window — Claude Code reported `context_window_size: 1000000` for
/// Haiku 5.5 on this machine; older models have 200K. An `[1m]` suffix also
/// means 1M.
pub(crate) fn context_window_tokens(model: &str) -> u64 {
    const MILLION: u64 = 1_000_000;
    let m = super::pricing::normalize_model(model);
    if model.contains("[1m]")
        || m.starts_with("claude-fable-")
        || m.starts_with("claude-mythos-")
        || m.starts_with("claude-opus-5")
        || m.starts_with("claude-sonnet-5")
        || m.starts_with("claude-haiku-5")
        || [
            "claude-opus-4-6",
            "claude-opus-4-7",
            "claude-opus-4-8",
            "claude-sonnet-4-6",
        ]
        .iter()
        .any(|p| m.starts_with(p))
    {
        MILLION
    } else {
        200_000
    }
}

fn epoch_ms(v: &Value) -> Option<i64> {
    v.as_f64().map(|r| {
        if r < 1e12 {
            (r * 1000.0) as i64
        } else {
            r as i64
        }
    })
}

fn percent(u: f64) -> f64 {
    if u <= 1.0 { u * 100.0 } else { u }
}

/// Plan readings in a `quotaLimits` stamp: the rejected window at 100 %,
/// and any `unifiedWindows` utilisation Claude Code included.
fn quota_readings(q: &Value, observed_at_ms: i64) -> Vec<PlanReading> {
    let mut out = Vec::new();
    let status = q.get("status").and_then(Value::as_str).unwrap_or_default();
    if let Some(kind) = q.get("rateLimitType").and_then(Value::as_str)
        && matches!(status, "rejected" | "blocked")
        && kind != "overage"
    {
        out.push(PlanReading {
            first_observed_at_ms: None,
            kind: kind.to_string(),
            used_percent: 100.0,
            resets_at_ms: q.get("resetsAt").and_then(epoch_ms),
            window_minutes: None,
            observed_at_ms,
            origin: Some(super::live::ORIGIN_TRANSCRIPT.to_string()),
        });
    }
    if let Some(windows) = q.get("unifiedWindows").and_then(Value::as_object) {
        for (kind, w) in windows {
            if out.iter().any(|r| &r.kind == kind) {
                continue;
            }
            let Some(u) = w.get("utilization").and_then(Value::as_f64) else {
                continue;
            };
            out.push(PlanReading {
                first_observed_at_ms: None,
                kind: kind.clone(),
                used_percent: percent(u),
                resets_at_ms: w.get("resetsAt").and_then(epoch_ms),
                window_minutes: None,
                observed_at_ms,
                origin: Some(super::live::ORIGIN_TRANSCRIPT.to_string()),
            });
        }
    }
    out
}

/// Turn a `quotaLimits` stamp into a provider limit. Only stamps that say
/// something actionable are kept: a rejection, or a utilisation figure.
fn quota_limit(q: &Value, observed_at_ms: i64) -> Option<ProviderLimit> {
    let status = q.get("status").and_then(Value::as_str).unwrap_or_default();
    let kind = q
        .get("rateLimitType")
        .and_then(Value::as_str)
        .unwrap_or("quota")
        .to_string();
    let reached = matches!(status, "rejected" | "blocked");
    let used_percent = q
        .get("utilization")
        .and_then(Value::as_f64)
        .map(|u| if u <= 1.0 { u * 100.0 } else { u });
    if !reached && used_percent.is_none() {
        return None;
    }
    let resets_at_ms = q.get("resetsAt").and_then(Value::as_f64).map(|r| {
        // Seconds today; tolerate milliseconds should that ever change.
        if r < 1e12 {
            (r * 1000.0) as i64
        } else {
            r as i64
        }
    });
    let label = if kind.starts_with("five_hour") {
        "5h".to_string()
    } else if kind.starts_with("seven_day") {
        "7d".to_string()
    } else {
        kind.replace('_', " ")
    };
    Some(ProviderLimit {
        label,
        kind,
        used_percent,
        resets_at_ms,
        window_minutes: None,
        reached,
        observed_at_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed copies of real Claude Code 2.1.333 lines.
    const ASSISTANT_A1: &str = r#"{"parentUuid":"866b","isSidechain":false,"message":{"model":"claude-fable-5-2","id":"msg_A","type":"message","role":"assistant","content":[{"type":"thinking","thinking":""}],"stop_reason":"tool_use","usage":{"input_tokens":2,"cache_creation_input_tokens":20698,"cache_read_input_tokens":31653,"output_tokens":2419,"output_tokens_details":{"thinking_tokens":647},"server_tool_use":{"web_search_requests":0,"web_fetch_requests":0},"service_tier":"standard","cache_creation":{"ephemeral_1h_input_tokens":20698,"ephemeral_5m_input_tokens":0},"inference_geo":"global","speed":"standard"}},"requestId":"req_A","type":"assistant","uuid":"u1","timestamp":"2026-12-01T09:52:00.661Z","sessionId":"accc14d5","cwd":"/Users/me/raum","version":"2.1.333"}"#;
    // Same API response, second content block: must not double count.
    const ASSISTANT_A2: &str = r#"{"parentUuid":"u1","message":{"model":"claude-fable-5-2","id":"msg_A","role":"assistant","content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"ls"}}],"usage":{"input_tokens":2,"cache_creation_input_tokens":20698,"cache_read_input_tokens":31653,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":20698},"output_tokens":2419}},"requestId":"req_A","type":"assistant","uuid":"u2","timestamp":"2026-12-01T09:52:01.000Z","sessionId":"accc14d5","cwd":"/Users/me/raum"}"#;
    const ASSISTANT_B: &str = r#"{"message":{"model":"claude-haiku-5-5","id":"msg_B","role":"assistant","content":[],"usage":{"input_tokens":1220,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":169}},"requestId":"req_B","type":"assistant","timestamp":"2026-12-01T09:53:00.000Z","sessionId":"accc14d5","cwd":"/Users/me/raum"}"#;
    const USER_WITH_WORD_USAGE: &str = r#"{"type":"user","message":{"role":"user","content":"what is the \"usage\" of this"},"timestamp":"2026-12-01T09:51:00.000Z","sessionId":"accc14d5","cwd":"/Users/me/raum"}"#;
    const SYNTHETIC: &str = r#"{"type":"assistant","isApiErrorMessage":true,"message":{"model":"<synthetic>","id":"x","role":"assistant","content":[],"usage":{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}},"timestamp":"2026-12-01T09:54:00.000Z","sessionId":"accc14d5"}"#;
    const QUOTA_REJECTED: &str = r#"{"type":"assistant","isApiErrorMessage":true,"quotaLimits":{"status":"rejected","resetsAt":1796263200,"unifiedRateLimitFallbackAvailable":false,"rateLimitType":"seven_day_overage_included","overageStatus":"rejected","overageDisabledReason":"org_level_disabled","upgradePaths":["overage"],"isUsingOverage":false},"message":{"model":"<synthetic>","id":"y","role":"assistant","content":[],"usage":{"input_tokens":0,"output_tokens":0}},"timestamp":"2026-11-30T16:32:00.227Z","sessionId":"e9e4"}"#;

    fn parse(lines: &[&str]) -> FileData {
        let mut parser = ClaudeParser::default();
        let mut data = FileData::default();
        for line in lines {
            if ClaudeParser::wants(line.as_bytes()) {
                assert!(parser.parse_line(line.as_bytes(), &mut data), "{line}");
            }
        }
        data
    }

    #[test]
    fn reads_usage_and_collapses_streamed_blocks() {
        let data = parse(&[
            ASSISTANT_A1,
            ASSISTANT_A2,
            ASSISTANT_B,
            USER_WITH_WORD_USAGE,
        ]);
        assert_eq!(data.events.len(), 2);
        let a = &data.events[0];
        assert_eq!(a.model.as_deref(), Some("claude-fable-5-2"));
        assert_eq!(a.timestamp_ms, 1_796_118_720_661);
        assert_eq!(a.input_tokens, 2);
        assert_eq!(a.output_tokens, 2419);
        assert_eq!(a.cache_read_tokens, 31_653);
        assert_eq!(a.cache_write_tokens, 20_698);
        assert_eq!(a.cache_write_1h_tokens, 20_698);
        assert!(a.dedupe_key.is_some());
        let b = &data.events[1];
        assert_eq!(b.model.as_deref(), Some("claude-haiku-5-5"));
        assert_eq!(b.cache_write_1h_tokens, 0);
        assert_eq!(data.meta.session_id.as_deref(), Some("accc14d5"));
        assert_eq!(data.meta.cwd.as_deref(), Some("/Users/me/raum"));
        assert!(data.limit.is_none());
    }

    #[test]
    fn prefilter_skips_lines_without_usage() {
        assert!(!ClaudeParser::wants(
            br#"{"type":"api-request-blob","message":{"role":"system"}}"#
        ));
        assert!(ClaudeParser::wants(ASSISTANT_B.as_bytes()));
    }

    #[test]
    fn drops_zero_usage_placeholders_but_keeps_quota_stamps() {
        let data = parse(&[SYNTHETIC, QUOTA_REJECTED]);
        assert!(data.events.is_empty());
        let obs = data.limit.expect("quota observation");
        assert_eq!(obs.limits.len(), 1);
        let limit = &obs.limits[0];
        assert_eq!(limit.label, "7d");
        assert_eq!(limit.kind, "seven_day_overage_included");
        assert!(limit.reached);
        assert_eq!(limit.used_percent, None);
        assert_eq!(limit.resets_at_ms, Some(1_796_263_200_000));
        // The rejection is also a 100 % reading of that (model-scoped) window.
        assert_eq!(data.readings.len(), 1);
        assert_eq!(data.readings[0].kind, "seven_day_overage_included");
        assert!((data.readings[0].used_percent - 100.0).abs() < f64::EPSILON);
    }

    #[test]
    fn unified_windows_become_readings() {
        let line = r#"{"type":"assistant","timestamp":"2026-12-01T10:00:00.000Z","quotaLimits":{"status":"allowed_warning","rateLimitType":"five_hour","utilization":0.91,"unifiedWindows":{"five_hour":{"utilization":0.91,"resetsAt":1796130000,"status":"allowed_warning"},"seven_day":{"utilization":0.4,"resetsAt":1796263200}}},"message":{"id":"z","model":"<synthetic>","usage":{"input_tokens":0,"output_tokens":0}}}"#;
        let data = parse(&[line]);
        let mut kinds: Vec<(String, i64)> = data
            .readings
            .iter()
            .map(|r| (r.kind.clone(), r.used_percent.round() as i64))
            .collect();
        kinds.sort();
        assert_eq!(
            kinds,
            [("five_hour".to_string(), 91), ("seven_day".to_string(), 40)]
        );
    }

    #[test]
    fn context_fill_and_whole_file_totals() {
        let data = parse(&[ASSISTANT_A1, ASSISTANT_A2, ASSISTANT_B]);
        // Newest call (Haiku 5.5: 1M window) holds 1220 prompt tokens.
        let ctx = data.context.unwrap();
        assert_eq!(ctx.used_tokens, 1220);
        assert_eq!(ctx.window_tokens, 1_000_000);
        assert!(ctx.estimated);
        // One accumulator per model, never pruned.
        assert_eq!(data.all_time.len(), 2);
        let fable = data
            .all_time
            .iter()
            .find(|u| u.model.as_deref() == Some("claude-fable-5-2"))
            .unwrap();
        assert_eq!(fable.output_tokens, 2419);
        assert_eq!(context_window_tokens("claude-opus-4-5-20251101"), 200_000);
        assert_eq!(context_window_tokens("claude-sonnet-4-5[1m]"), 1_000_000);
    }

    #[test]
    fn a_prompt_past_200k_means_the_1m_window() {
        // Sonnet 4.5 with the 1M context: the transcript says only
        // `claude-sonnet-4-5-…`, but the prompt held 450K tokens.
        let line = r#"{"type":"assistant","timestamp":"2026-12-01T10:00:00.000Z","sessionId":"s","requestId":"r","message":{"id":"m","model":"claude-sonnet-4-5-20250929","usage":{"input_tokens":10,"cache_read_input_tokens":449990,"cache_creation_input_tokens":0,"output_tokens":5}}}"#;
        let ctx = parse(&[line]).context.unwrap();
        assert_eq!(ctx.window_tokens, 1_000_000);
        assert!((ctx.used_percent - 45.0).abs() < 1e-9);
        // Below 200K the model's own window stands.
        let small = line.replace("449990", "99990");
        assert_eq!(parse(&[&small]).context.unwrap().window_tokens, 200_000);
    }

    #[test]
    fn torn_line_reports_failure() {
        let mut parser = ClaudeParser::default();
        let mut data = FileData::default();
        let torn = &ASSISTANT_B[..ASSISTANT_B.len() / 2];
        assert!(!parser.parse_line(torn.as_bytes(), &mut data));
        assert!(data.events.is_empty());
    }
}
