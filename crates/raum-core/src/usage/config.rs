//! `[usage]` in `config.toml`: user budgets per harness, the warn threshold
//! and price overrides.
//!
//! Budgets are **soft**. Crossing one makes raum warn — clearly — but it never
//! stops, pauses or blocks a running session.
//!
//! ```toml
//! [usage]
//! warn_percent = 80
//!
//! [usage.claude-code]
//! five_hour_usd = 20.0
//! weekly_tokens = 500000000
//!
//! [usage.prices."gpt-6.2-sol"]
//! input = 2.0
//! output = 10.0
//! cache_read = 0.1
//! ```

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::pricing::ModelPrice;
use super::types::UsageWindow;
use crate::agent::AgentKind;

pub const DEFAULT_WARN_PERCENT: u8 = 80;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsageConfig {
    // Primitives first for TOML ordering.
    /// Master switch for the usage scan and readout. On by default — it only
    /// reads the harnesses' own files on this machine.
    pub enabled: bool,
    /// Percent of a budget at which the readout turns to a warning.
    pub warn_percent: u8,
    /// Read Claude Code's plan windows with a tiny headless probe
    /// (`claude -p`, ~700 tokens) — the exact `rate_limit_event`.
    pub claude_probe: bool,
    /// Minimum minutes between probes (only after Claude turns, while raum
    /// is focused, or on an explicit refresh).
    pub claude_probe_minutes: u32,
    /// Read Codex plan windows / spend limit from `codex app-server`
    /// (`account/rateLimits/read`; no model call).
    pub codex_rate_limits: bool,
    pub codex_rate_limits_minutes: u32,
    /// Opt-in: launch Claude Code panes with a status-line tap (exact
    /// per-pane context fill and free plan readings). Changes how Claude
    /// panes start, so it is off by default.
    pub claude_statusline: bool,
    #[serde(
        rename = "claude-code",
        skip_serializing_if = "HarnessBudgets::is_empty"
    )]
    pub claude_code: HarnessBudgets,
    #[serde(skip_serializing_if = "HarnessBudgets::is_empty")]
    pub codex: HarnessBudgets,
    #[serde(skip_serializing_if = "HarnessBudgets::is_empty")]
    pub opencode: HarnessBudgets,
    /// Per-model price overrides (USD per million tokens), keyed by model id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub prices: BTreeMap<String, ModelPrice>,
}

impl Default for UsageConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            warn_percent: DEFAULT_WARN_PERCENT,
            claude_probe: true,
            claude_probe_minutes: super::live::DEFAULT_CLAUDE_PROBE_MINUTES,
            codex_rate_limits: true,
            codex_rate_limits_minutes: super::live::DEFAULT_CODEX_READ_MINUTES,
            claude_statusline: false,
            claude_code: HarnessBudgets::default(),
            codex: HarnessBudgets::default(),
            opencode: HarnessBudgets::default(),
            prices: BTreeMap::new(),
        }
    }
}

impl UsageConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Budgets for `kind`; `None` for the shell, which has no usage.
    #[must_use]
    pub fn budgets(&self, kind: AgentKind) -> Option<&HarnessBudgets> {
        match kind {
            AgentKind::ClaudeCode => Some(&self.claude_code),
            AgentKind::Codex => Some(&self.codex),
            AgentKind::OpenCode => Some(&self.opencode),
            AgentKind::Shell => None,
        }
    }

    /// Clamp values the UI or a hand edit could get wrong: the threshold to
    /// 1..=100, and non-finite / non-positive budgets to "no budget".
    pub fn sanitize(&mut self) {
        self.warn_percent = self.warn_percent.clamp(1, 100);
        self.claude_probe_minutes = self.claude_probe_minutes.clamp(5, 24 * 60);
        self.codex_rate_limits_minutes = self.codex_rate_limits_minutes.clamp(1, 24 * 60);
        for budgets in [&mut self.claude_code, &mut self.codex, &mut self.opencode] {
            budgets.sanitize();
        }
        self.prices
            .retain(|id, p| !id.trim().is_empty() && p.is_valid());
    }
}

/// One harness's budgets. Each window can carry a token budget, a USD budget,
/// both, or neither; when both are set the window is judged by whichever is
/// further along.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HarnessBudgets {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub five_hour_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub five_hour_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekly_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekly_usd: Option<f64>,
}

impl HarnessBudgets {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `(tokens, usd)` budget for `window`.
    #[must_use]
    pub fn for_window(&self, window: UsageWindow) -> (Option<u64>, Option<f64>) {
        match window {
            UsageWindow::FiveHour => (self.five_hour_tokens, self.five_hour_usd),
            UsageWindow::Today => (self.daily_tokens, self.daily_usd),
            UsageWindow::Week => (self.weekly_tokens, self.weekly_usd),
        }
    }

    fn sanitize(&mut self) {
        for t in [
            &mut self.five_hour_tokens,
            &mut self.daily_tokens,
            &mut self.weekly_tokens,
        ] {
            if *t == Some(0) {
                *t = None;
            }
        }
        for usd in [
            &mut self.five_hour_usd,
            &mut self.daily_usd,
            &mut self.weekly_usd,
        ] {
            if usd.is_some_and(|v| !v.is_finite() || v <= 0.0) {
                *usd = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_round_trips_to_nothing() {
        let cfg = UsageConfig::default();
        assert!(cfg.is_default());
        assert_eq!(
            toml::to_string(&cfg).unwrap().trim(),
            "enabled = true\nwarn_percent = 80\nclaude_probe = true\nclaude_probe_minutes = 10\n\
             codex_rate_limits = true\ncodex_rate_limits_minutes = 3\nclaude_statusline = false"
        );
    }

    #[test]
    fn parses_the_documented_shape() {
        let raw = r#"
warn_percent = 75

[claude-code]
five_hour_usd = 20.0
weekly_tokens = 500000000

[codex]
daily_usd = 5

[prices."gpt-6.2-sol"]
input = 2.0
output = 10.0
cache_read = 0.1
"#;
        let cfg: UsageConfig = toml::from_str(raw).unwrap();
        assert!(cfg.enabled);
        assert_eq!(cfg.warn_percent, 75);
        assert_eq!(cfg.claude_code.five_hour_usd, Some(20.0));
        assert_eq!(cfg.claude_code.weekly_tokens, Some(500_000_000));
        assert_eq!(cfg.codex.daily_usd, Some(5.0));
        assert!(cfg.opencode.is_empty());
        let price = cfg.prices["gpt-6.2-sol"];
        assert_eq!(price.cache_read, Some(0.1));
        assert_eq!(price.cache_write, None);
        // And back: empty harness tables and prices are not written.
        let out = toml::to_string(&cfg).unwrap();
        assert!(out.contains("[claude-code]"));
        assert!(!out.contains("[opencode]"));
        let again: UsageConfig = toml::from_str(&out).unwrap();
        assert_eq!(again, cfg);
    }

    #[test]
    fn sanitize_drops_nonsense() {
        let mut cfg = UsageConfig {
            warn_percent: 0,
            ..UsageConfig::default()
        };
        cfg.codex.five_hour_tokens = Some(0);
        cfg.codex.daily_usd = Some(-1.0);
        cfg.codex.weekly_usd = Some(f64::NAN);
        cfg.codex.weekly_tokens = Some(10);
        cfg.sanitize();
        assert_eq!(cfg.warn_percent, 1);
        assert_eq!(cfg.codex.five_hour_tokens, None);
        assert_eq!(cfg.codex.daily_usd, None);
        assert_eq!(cfg.codex.weekly_usd, None);
        assert_eq!(cfg.codex.weekly_tokens, Some(10));
        let price = |input: f64, cache_read: Option<f64>| ModelPrice {
            input,
            output: 1.0,
            cache_read,
            cache_write: None,
            cache_write_1h: None,
        };
        cfg.prices.insert("ok".into(), price(1.0, Some(0.1)));
        cfg.prices
            .insert("nan-cache".into(), price(1.0, Some(f64::NAN)));
        cfg.prices.insert("negative".into(), price(-2.0, None));
        cfg.warn_percent = 250;
        cfg.claude_probe_minutes = 1;
        cfg.sanitize();
        assert_eq!(cfg.prices.keys().collect::<Vec<_>>(), ["ok"]);
        assert_eq!(cfg.warn_percent, 100);
        assert_eq!(
            cfg.claude_probe_minutes, 5,
            "probes are never more often than 5 min"
        );
    }
}
