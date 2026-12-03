//! Token → USD estimates.
//!
//! Claude Code and Codex record tokens but no money, so raum multiplies by a
//! small built-in price table. Every figure that comes out of it is an
//! **estimate** at public API list prices: a subscription plan bills
//! differently, prices change, and the table is never fetched at runtime (raum
//! makes no outbound network calls). Users override or extend it per model in
//! `config.toml` under `[usage.prices."<model-id>"]`; an override wins over the
//! built-in entry for the same id.
//!
//! OpenCode records its own per-message cost, which is used as-is.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::types::Usage;

/// USD per **million** tokens.
///
/// Only `input` and `output` are required. The cache rates default to the
/// conventional multiples of the input rate when omitted: cache read 0.1×,
/// cache write 1.25× (five-minute TTL) and 2× (one-hour TTL).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModelPrice {
    pub input: f64,
    pub output: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_1h: Option<f64>,
}

impl ModelPrice {
    const fn new(input: f64, output: f64, cache_read: f64) -> Self {
        Self {
            input,
            output,
            cache_read: Some(cache_read),
            cache_write: None,
            cache_write_1h: None,
        }
    }

    /// OpenAI-style pricing: no surcharge for writing the cache.
    const fn flat_cache_write(mut self) -> Self {
        self.cache_write = Some(self.input);
        self.cache_write_1h = Some(self.input);
        self
    }

    /// Every rate given is a finite, non-negative number. A hand-edited
    /// `nan` or negative rate would turn whole totals into NaN (serialized
    /// as `null`) or negative dollars.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        [self.input, self.output]
            .into_iter()
            .chain(self.cache_read)
            .chain(self.cache_write)
            .chain(self.cache_write_1h)
            .all(|r| r.is_finite() && r >= 0.0)
    }

    #[must_use]
    pub fn cache_read_rate(&self) -> f64 {
        self.cache_read.unwrap_or(self.input * 0.1)
    }

    #[must_use]
    pub fn cache_write_rate(&self) -> f64 {
        self.cache_write.unwrap_or(self.input * 1.25)
    }

    #[must_use]
    pub fn cache_write_1h_rate(&self) -> f64 {
        self.cache_write_1h.unwrap_or(self.input * 2.0)
    }

    /// Estimated USD for one record.
    #[must_use]
    pub fn cost(&self, usage: &Usage) -> f64 {
        let write_1h = usage.cache_write_1h_tokens.min(usage.cache_write_tokens);
        let write_5m = usage.cache_write_tokens - write_1h;
        (usage.input_tokens as f64 * self.input
            + usage.output_tokens as f64 * self.output
            + usage.cache_read_tokens as f64 * self.cache_read_rate()
            + write_5m as f64 * self.cache_write_rate()
            + write_1h as f64 * self.cache_write_1h_rate())
            / 1_000_000.0
    }
}

/// Built-in list prices, USD per million tokens.
///
/// Anthropic rows: first-party API list prices (Claude API reference, cached
/// 2026-11-03). Fable 5.2 and Sonnet 5.5 were cross-checked against the
/// per-model `costUSD` Claude Code itself writes into `cost-state` transcript
/// records on a real machine — an exact fit, including 1.25× / 2× cache-write
/// multipliers. Haiku 5.5 is priced at its ≤100K-prompt tier.
///
/// OpenAI rows: **unverified** — taken from third-party price listings, not an
/// official source. Override them in config if they matter to you.
const BUILTIN: &[(&str, ModelPrice)] = &[
    // Anthropic — current generation.
    ("claude-fable-5-2", ModelPrice::new(8.0, 40.0, 0.20)),
    ("claude-mythos-5-2", ModelPrice::new(8.0, 40.0, 0.20)),
    ("claude-fable-5-1", ModelPrice::new(10.0, 50.0, 1.0)),
    ("claude-mythos-5-1", ModelPrice::new(10.0, 50.0, 1.0)),
    ("claude-fable-5", ModelPrice::new(10.0, 50.0, 1.0)),
    ("claude-mythos-5", ModelPrice::new(10.0, 50.0, 1.0)),
    ("claude-opus-5-5", ModelPrice::new(4.0, 20.0, 0.20)),
    ("claude-opus-5", ModelPrice::new(5.0, 25.0, 0.50)),
    ("claude-sonnet-5-5", ModelPrice::new(2.0, 10.0, 0.10)),
    ("claude-sonnet-5", ModelPrice::new(2.0, 10.0, 0.20)),
    ("claude-haiku-5-5", ModelPrice::new(0.10, 0.50, 0.01)),
    // Anthropic — previous generations still served.
    ("claude-opus-4-8", ModelPrice::new(5.0, 25.0, 0.50)),
    ("claude-opus-4-7", ModelPrice::new(5.0, 25.0, 0.50)),
    ("claude-opus-4-6", ModelPrice::new(5.0, 25.0, 0.50)),
    ("claude-opus-4-5", ModelPrice::new(5.0, 25.0, 0.50)),
    ("claude-opus-4-1", ModelPrice::new(15.0, 75.0, 1.50)),
    ("claude-opus-4", ModelPrice::new(15.0, 75.0, 1.50)),
    ("claude-sonnet-4-6", ModelPrice::new(3.0, 15.0, 0.30)),
    ("claude-sonnet-4-5", ModelPrice::new(3.0, 15.0, 0.30)),
    ("claude-sonnet-4", ModelPrice::new(3.0, 15.0, 0.30)),
    ("claude-haiku-4-5", ModelPrice::new(1.0, 5.0, 0.10)),
    // OpenAI — unverified, see above.
    (
        "gpt-6.2-sol",
        ModelPrice::new(2.0, 10.0, 0.10).flat_cache_write(),
    ),
    (
        "gpt-6.1-sol",
        ModelPrice::new(2.0, 10.0, 0.10).flat_cache_write(),
    ),
    (
        "gpt-6-luna",
        ModelPrice::new(0.10, 0.50, 0.01).flat_cache_write(),
    ),
    (
        "gpt-5-mini",
        ModelPrice::new(0.25, 2.0, 0.025).flat_cache_write(),
    ),
    (
        "gpt-5",
        ModelPrice::new(1.25, 10.0, 0.125).flat_cache_write(),
    ),
    (
        "gpt-5.1",
        ModelPrice::new(1.25, 10.0, 0.125).flat_cache_write(),
    ),
];

/// Characters that may follow a matched model id: end of string, a dated
/// snapshot (`claude-opus-4-5-20251101`), a Vertex `@` version, or Claude
/// Code's `[1m]` context suffix.
fn is_boundary(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with(['-', '@', '['])
}

/// Normalise a model id as harnesses write it into a lookup key: lowercase,
/// provider prefix dropped (`openai/gpt-…`, `anthropic.claude-…`,
/// `us.anthropic.claude-…`), and for Claude ids dots folded to dashes —
/// OpenCode's GitHub Copilot provider writes `claude-opus-4.5`.
#[must_use]
pub fn normalize_model(model: &str) -> String {
    let lower = model.trim().to_ascii_lowercase();
    let tail = lower.rsplit('/').next().unwrap_or(&lower);
    if let Some(at) = tail.find("claude-") {
        return tail[at..].replace('.', "-");
    }
    tail.to_string()
}

/// Model → price lookup: user overrides first, then the built-in table.
/// Matching is by longest id that is a prefix of the normalised model and
/// ends on a boundary (see [`is_boundary`]).
#[derive(Debug, Clone, Default)]
pub struct PriceTable {
    overrides: Vec<(String, ModelPrice)>,
}

impl PriceTable {
    #[must_use]
    pub fn builtin() -> Self {
        Self::default()
    }

    /// Invalid overrides (see [`ModelPrice::is_valid`]) are ignored, so the
    /// built-in price answers instead.
    #[must_use]
    pub fn with_overrides(overrides: &BTreeMap<String, ModelPrice>) -> Self {
        Self {
            overrides: overrides
                .iter()
                .filter(|(_, price)| price.is_valid())
                .map(|(id, price)| (normalize_model(id), *price))
                .collect(),
        }
    }

    #[must_use]
    pub fn lookup(&self, model: &str) -> Option<ModelPrice> {
        let key = normalize_model(model);
        best_match(&key, self.overrides.iter().map(|(id, p)| (id.as_str(), *p)))
            .or_else(|| best_match(&key, BUILTIN.iter().map(|(id, p)| (*id, *p))))
    }
}

fn best_match<'a>(
    key: &str,
    candidates: impl Iterator<Item = (&'a str, ModelPrice)>,
) -> Option<ModelPrice> {
    candidates
        .filter(|(id, _)| key.strip_prefix(id).is_some_and(is_boundary))
        .max_by_key(|(id, _)| id.len())
        .map(|(_, price)| price)
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;

    fn usage(input: u64, output: u64, read: u64, write: u64, write_1h: u64) -> Usage {
        Usage {
            timestamp_ms: 0,
            model: None,
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: read,
            cache_write_tokens: write,
            cache_write_1h_tokens: write_1h,
            cost_usd: None,
            dedupe_key: None,
        }
    }

    #[test]
    fn fable_5_2_matches_claude_codes_own_cost_state() {
        // Token totals and `costUSD` from a real `cost-state` record Claude
        // Code wrote for one session (all cache writes used the 1h TTL).
        let price = PriceTable::builtin().lookup("claude-fable-5-2").unwrap();
        let u = usage(132, 32_267, 2_477_255, 140_451, 140_451);
        let cost = price.cost(&u);
        assert!((cost - 4.034_403).abs() < 1e-6, "{cost}");
    }

    #[test]
    fn sonnet_5_5_matches_claude_codes_own_cost_state() {
        // Rate check per token class (derived the same way: exact fit).
        let p = PriceTable::builtin().lookup("claude-sonnet-5-5").unwrap();
        assert!((p.cost(&usage(1_000_000, 0, 0, 0, 0)) - 2.0).abs() < 1e-9);
        assert!((p.cost(&usage(0, 1_000_000, 0, 0, 0)) - 10.0).abs() < 1e-9);
        assert!((p.cost(&usage(0, 0, 1_000_000, 0, 0)) - 0.10).abs() < 1e-9);
        assert!((p.cost(&usage(0, 0, 0, 1_000_000, 1_000_000)) - 4.0).abs() < 1e-9);
        assert!((p.cost(&usage(0, 0, 0, 1_000_000, 0)) - 2.5).abs() < 1e-9);
    }

    #[test]
    fn lookup_uses_longest_boundary_prefix() {
        let t = PriceTable::builtin();
        // Dated snapshot resolves to its family.
        assert_eq!(t.lookup("claude-opus-4-5-20251101").unwrap().input, 5.0);
        // `claude-opus-4` must not swallow `claude-opus-4-5`, and the old
        // dated Opus 4 id must not be read as 4.5.
        assert_eq!(t.lookup("claude-opus-4-20250514").unwrap().input, 15.0);
        // `claude-sonnet-5` is a prefix of `claude-sonnet-5-5`; longest wins.
        assert_eq!(
            t.lookup("claude-sonnet-5-5").unwrap().cache_read,
            Some(0.10)
        );
        assert_eq!(t.lookup("claude-sonnet-5").unwrap().cache_read, Some(0.20));
        // `gpt-5` must not match `gpt-5.2-codex` (dot is not a boundary) …
        assert!(t.lookup("gpt-5.2-codex").is_none());
        // … but does cover `gpt-5-codex`.
        assert_eq!(t.lookup("gpt-5-codex").unwrap().input, 1.25);
        assert_eq!(t.lookup("gpt-5-mini").unwrap().input, 0.25);
        // Unknown models have no price rather than a guessed one.
        assert!(t.lookup("codex-auto-review").is_none());
        assert!(t.lookup("<synthetic>").is_none());
    }

    #[test]
    fn provider_prefixes_and_copilot_dots_are_normalised() {
        let t = PriceTable::builtin();
        assert_eq!(
            normalize_model("us.anthropic.claude-opus-4-5"),
            "claude-opus-4-5"
        );
        assert_eq!(
            normalize_model("anthropic/claude-opus-4.5"),
            "claude-opus-4-5"
        );
        assert_eq!(normalize_model("openai/GPT-6.2-Sol"), "gpt-6.2-sol");
        assert_eq!(t.lookup("claude-opus-4.5").unwrap().input, 5.0);
        assert_eq!(t.lookup("claude-fable-5-2[1m]").unwrap().input, 8.0);
    }

    #[test]
    fn overrides_win_and_extend() {
        let mut map = BTreeMap::new();
        map.insert(
            "claude-fable-5-2".to_string(),
            ModelPrice {
                input: 1.0,
                output: 2.0,
                cache_read: None,
                cache_write: None,
                cache_write_1h: None,
            },
        );
        map.insert(
            "codex-auto-review".to_string(),
            ModelPrice {
                input: 3.0,
                output: 4.0,
                cache_read: Some(0.0),
                cache_write: None,
                cache_write_1h: None,
            },
        );
        let t = PriceTable::with_overrides(&map);
        let fable = t.lookup("claude-fable-5-2").unwrap();
        assert_eq!(fable.input, 1.0);
        // Omitted cache rates fall back to the conventional multiples.
        assert!((fable.cache_read_rate() - 0.1).abs() < 1e-12);
        assert!((fable.cache_write_rate() - 1.25).abs() < 1e-12);
        assert!((fable.cache_write_1h_rate() - 2.0).abs() < 1e-12);
        assert_eq!(t.lookup("codex-auto-review").unwrap().input, 3.0);
        // Built-ins still answer for everything not overridden.
        assert_eq!(t.lookup("claude-opus-5-5").unwrap().input, 4.0);
    }

    #[test]
    fn invalid_overrides_fall_back_to_the_builtin_price() {
        let bad = |input: f64, cache_read: Option<f64>| ModelPrice {
            input,
            output: 1.0,
            cache_read,
            cache_write: None,
            cache_write_1h: None,
        };
        let mut map = BTreeMap::new();
        map.insert("claude-fable-5-2".to_string(), bad(f64::NAN, None));
        map.insert("claude-sonnet-5-5".to_string(), bad(1.0, Some(-0.5)));
        map.insert("mystery".to_string(), bad(-1.0, None));
        let t = PriceTable::with_overrides(&map);
        assert_eq!(t.lookup("claude-fable-5-2").unwrap().input, 8.0);
        assert_eq!(t.lookup("claude-sonnet-5-5").unwrap().input, 2.0);
        assert!(t.lookup("mystery").is_none());
        let cost = t
            .lookup("claude-fable-5-2")
            .unwrap()
            .cost(&usage(1, 1, 1, 1, 0));
        assert!(cost.is_finite() && cost > 0.0);
    }

    #[test]
    fn openai_rows_do_not_surcharge_cache_writes() {
        let p = PriceTable::builtin().lookup("gpt-6.2-sol").unwrap();
        assert!((p.cost(&usage(0, 0, 0, 1_000_000, 0)) - 2.0).abs() < 1e-9);
    }
}
