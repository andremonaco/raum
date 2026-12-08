//! Provider plan windows: from readings to "N % used, runs out at T".
//!
//! A plan window (Claude's 5-hour and weekly limits, Codex's primary and
//! secondary windows) is only ever *measured* by the harness — the provider
//! puts the utilisation in response headers, the harness passes it on.
//! Between readings raum estimates, and every estimate says what it rests on:
//!
//! 1. **Measured** — the newest reading in the current window is at most
//!    [`FRESH_MS`] old: shown as is.
//! 2. **Extrapolated** — an older reading in the current window, plus the
//!    local usage since then converted with the calibration below.
//! 3. **Estimated** — no reading in the current window: local usage since
//!    the window started, divided by the calibration.
//!
//! **Calibration.** Providers do not publish what a percent of a window is
//! worth in tokens, and it is not a plain token count (cache reads and model
//! choice weigh differently). The best local proxy is API-equivalent dollars:
//! list prices already weigh models and cache reads the way the provider
//! values them. Every reading pairs a percentage with the dollars of local
//! usage in that window up to that moment; the median of `dollars / percent`
//! over all usable readings (≥ [`MIN_CALIBRATION_PERCENT`]) is the user's own
//! exchange rate. A limit hit counts as a 100 % reading. Usage on other
//! machines or in the provider's web/desktop apps also fills the window but is
//! invisible here, so the rate absorbs it as noise.
//!
//! **Projection.** Pace comes from readings in the last two hours when at
//! least two span ten minutes; otherwise from the last hour of local usage
//! through the calibration. The window "runs out" when that pace reaches
//! 100 % before the reset.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::time::{MS_PER_DAY, MS_PER_HOUR, MS_PER_MINUTE};
use super::types::{PlanReading, PlanWindow, ReadingSource};

/// A reading younger than this is shown as measured. Slightly longer than
/// the default Claude probe interval, so a probed window stays "measured".
pub const FRESH_MS: i64 = 15 * MS_PER_MINUTE;
/// Readings below this percentage are too coarse to calibrate with:
/// providers report whole percents, so 1 % carries up to ±50 % error.
pub const MIN_CALIBRATION_PERCENT: f64 = 3.0;
/// Readings inside this span count toward the measured pace.
const PACE_LOOKBACK_MS: i64 = 2 * MS_PER_HOUR;
const PACE_MIN_SPAN_MS: i64 = 10 * MS_PER_MINUTE;

/// A learned exchange rate for one window kind, kept across restarts so a
/// new window (whose readings do not exist yet) can still be estimated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Calibration {
    pub usd_per_percent: f64,
    pub samples: u32,
    pub updated_at_ms: i64,
}

/// Priors per window kind (`five_hour`, `seven_day`, `primary`, …).
pub type Calibrations = BTreeMap<String, Calibration>;

/// Time-ordered API-equivalent dollars of one harness's usage, with prefix
/// sums for cheap range queries.
#[derive(Debug, Clone)]
pub struct SpendSeries {
    ts: Vec<i64>,
    /// `prefix[i]` = dollars of the first `i` points; always non-empty.
    prefix: Vec<f64>,
}

impl Default for SpendSeries {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl SpendSeries {
    /// Build from `(timestamp_ms, usd)` points in any order.
    #[must_use]
    pub fn new(mut points: Vec<(i64, f64)>) -> Self {
        points.sort_by_key(|(t, _)| *t);
        let mut ts = Vec::with_capacity(points.len());
        let mut prefix = Vec::with_capacity(points.len() + 1);
        prefix.push(0.0);
        let mut acc = 0.0;
        for (t, usd) in points {
            acc += usd.max(0.0);
            ts.push(t);
            prefix.push(acc);
        }
        Self { ts, prefix }
    }

    /// Dollars with `from_ms <= t < to_ms`.
    #[must_use]
    pub fn sum(&self, from_ms: i64, to_ms: i64) -> f64 {
        if to_ms <= from_ms {
            return 0.0;
        }
        let a = self.ts.partition_point(|t| *t < from_ms);
        let b = self.ts.partition_point(|t| *t < to_ms);
        self.prefix[b] - self.prefix[a]
    }

    /// First timestamp at or after `from_ms`.
    #[must_use]
    pub fn first_at_or_after(&self, from_ms: i64) -> Option<i64> {
        let i = self.ts.partition_point(|t| *t < from_ms);
        self.ts.get(i).copied()
    }
}

/// Length of a window kind. Claude's kinds are named; Codex reports minutes.
#[must_use]
pub fn window_len_ms(kind: &str, window_minutes: Option<i64>) -> Option<i64> {
    if let Some(m) = window_minutes.filter(|m| *m > 0) {
        return Some(m * MS_PER_MINUTE);
    }
    if kind.starts_with("five_hour") {
        Some(5 * MS_PER_HOUR)
    } else if kind.starts_with("seven_day") {
        Some(7 * MS_PER_DAY)
    } else {
        None
    }
}

/// Display label: `5h`, `7d`, `7d Opus`, …
#[must_use]
pub fn window_label(kind: &str, window_minutes: Option<i64>) -> String {
    let base = match window_len_ms(kind, window_minutes) {
        Some(len) if len % MS_PER_DAY == 0 => format!("{}d", len / MS_PER_DAY),
        Some(len) if len % MS_PER_HOUR == 0 => format!("{}h", len / MS_PER_HOUR),
        Some(len) => format!("{}m", len / MS_PER_MINUTE),
        None if kind == "spend_limit" => "spend".to_string(),
        None => kind.replace('_', " "),
    };
    match kind {
        "seven_day_opus" => format!("{base} Opus"),
        "seven_day_sonnet" => format!("{base} Sonnet"),
        // Claude Code names this one "Fable limit".
        "seven_day_overage_included" => format!("{base} Fable"),
        "seven_day_oauth_apps" => format!("{base} apps"),
        _ => base,
    }
}

/// Model-scoped windows count only some models' usage, which the
/// all-models spend series cannot separate — they are shown when measured
/// but never calibrated or estimated.
fn is_model_scoped(kind: &str) -> bool {
    kind.starts_with("seven_day_")
}

/// A weekly (or longer) window resets on a fixed schedule; a shorter one
/// (the 5-hour window) starts with the first request after the last reset.
fn is_fixed_anchor(len_ms: i64) -> bool {
    len_ms >= MS_PER_DAY
}

/// `(dollars per percent, samples)` from readings whose window lies fully
/// inside the spend series' coverage.
#[must_use]
pub fn calibrate(
    readings: &[&PlanReading],
    len_ms: i64,
    spend: &SpendSeries,
    coverage_start_ms: i64,
) -> Option<(f64, u32)> {
    let mut ratios: Vec<f64> = readings
        .iter()
        .filter(|r| r.used_percent >= MIN_CALIBRATION_PERCENT)
        .filter_map(|r| {
            let start = r.resets_at_ms? - len_ms;
            let first = r.first_observed_at();
            if start < coverage_start_ms || first <= start {
                return None;
            }
            let usd = spend.sum(start, first + 1);
            (usd > 0.0).then(|| usd / r.used_percent)
        })
        .collect();
    if ratios.is_empty() {
        return None;
    }
    ratios.sort_by(f64::total_cmp);
    let mid = ratios.len() / 2;
    let median = if ratios.len().is_multiple_of(2) {
        f64::midpoint(ratios[mid - 1], ratios[mid])
    } else {
        ratios[mid]
    };
    Some((median, ratios.len() as u32))
}

/// Same window ⇔ same reset time (to the minute; providers round).
fn same_window(a: Option<i64>, b: Option<i64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() <= MS_PER_MINUTE,
        _ => false,
    }
}

/// Keep the latest confirmation of each (kind, window, percent), preserving
/// the first observation for pace. Drop readings last seen before oldest_ms.
#[must_use]
pub fn compact_readings(readings: &[PlanReading], oldest_ms: i64) -> Vec<PlanReading> {
    let mut out: Vec<PlanReading> = Vec::new();
    let mut sorted: Vec<&PlanReading> = readings
        .iter()
        .filter(|r| r.observed_at_ms >= oldest_ms)
        .collect();
    sorted.sort_by_key(|r| r.observed_at_ms);
    for r in sorted {
        let previous = out.iter_mut().find(|o| {
            o.kind == r.kind
                && (o.resets_at_ms.is_none() && r.resets_at_ms.is_none()
                    || same_window(o.resets_at_ms, r.resets_at_ms))
                && (o.used_percent - r.used_percent).abs() < f64::EPSILON
        });
        if let Some(previous) = previous {
            let first = previous.first_observed_at().min(r.first_observed_at());
            previous.clone_from(r);
            previous.first_observed_at_ms = (first < r.observed_at_ms).then_some(first);
        } else {
            out.push(r.clone());
        }
    }
    out.sort_by_key(|r| r.observed_at_ms);
    out
}

/// Turn readings (any kinds, any age) into the current plan windows.
///
/// `spend` must cover at least `coverage_start_ms..now_ms`.
///
/// `prior` supplies calibrations learned earlier for kinds whose readings in
/// the scanned range cannot calibrate (a fresh weekly window).
#[must_use]
pub fn plan_windows(
    readings: &[PlanReading],
    spend: &SpendSeries,
    coverage_start_ms: i64,
    now_ms: i64,
    prior: &Calibrations,
) -> Vec<PlanWindow> {
    let mut by_kind: BTreeMap<&str, Vec<&PlanReading>> = BTreeMap::new();
    for r in readings {
        by_kind.entry(r.kind.as_str()).or_default().push(r);
    }
    let mut out = Vec::new();
    for (kind, mut rs) in by_kind {
        rs.sort_by_key(|r| r.observed_at_ms);
        let Some(latest) = rs.last().copied() else {
            continue;
        };
        // A persisted rate of zero would divide every estimate into inf/NaN.
        let prior = prior
            .get(kind)
            .filter(|c| c.usd_per_percent.is_finite() && c.usd_per_percent > 0.0)
            .map(|c| (c.usd_per_percent, c.samples));
        if let Some(w) = window_for_kind(kind, &rs, latest, spend, coverage_start_ms, now_ms, prior)
        {
            out.push(w);
        }
    }
    // Most pressing first.
    out.sort_by(|a, b| b.used_percent.total_cmp(&a.used_percent));
    out
}

fn window_for_kind(
    kind: &str,
    rs: &[&PlanReading],
    latest: &PlanReading,
    spend: &SpendSeries,
    coverage_start_ms: i64,
    now_ms: i64,
    prior: Option<(f64, u32)>,
) -> Option<PlanWindow> {
    let minutes = latest.window_minutes;
    let len = window_len_ms(kind, minutes);
    let scoped = is_model_scoped(kind);
    let calibration = match (len, scoped) {
        (Some(len), false) => calibrate(rs, len, spend, coverage_start_ms).or(prior),
        _ => None,
    };

    // Where is the current window?
    let (start, resets) = match (latest.resets_at_ms, len) {
        (Some(r), Some(len)) if r > now_ms => (Some(r - len), Some(r)),
        (Some(r), Some(len)) if is_fixed_anchor(len) => {
            let periods = (now_ms - r) / len + 1;
            let next = r + periods * len;
            (Some(next - len), Some(next))
        }
        (Some(r), Some(len)) => match spend.first_at_or_after(r) {
            Some(t) if t + len > now_ms => (Some(t), Some(t + len)),
            // No usage since the window reset: a new one has not started.
            _ => (None, None),
        },
        (None, Some(_)) => (None, None),
        (_, None) => (None, latest.resets_at_ms.filter(|r| *r > now_ms)),
    };

    let in_window: Vec<&PlanReading> = rs
        .iter()
        .copied()
        .filter(|r| resets.is_some() && same_window(r.resets_at_ms, resets))
        .collect();
    let usd_per_pct = calibration.map(|(rate, _)| rate);
    let samples = calibration.map_or(0, |(_, n)| n);

    let newest = in_window
        .last()
        .copied()
        .or_else(|| latest.resets_at_ms.is_none().then_some(latest));
    let origin = newest.and_then(|r| r.origin.clone());
    let (used, source, basis, observed) = if let Some(newest) = newest {
        let age = now_ms - newest.observed_at_ms;
        match usd_per_pct {
            Some(rate) if resets.is_some() && age > FRESH_MS && !scoped => (
                newest.used_percent + spend.sum(newest.observed_at_ms + 1, now_ms + 1) / rate,
                ReadingSource::Extrapolated,
                format!("last reading + local usage since ({samples} readings calibrate)"),
                Some(newest.observed_at_ms),
            ),
            _ => (
                newest.used_percent,
                ReadingSource::Measured,
                "reported by the harness".to_string(),
                Some(newest.observed_at_ms),
            ),
        }
    } else if let (Some(rate), Some(start)) = (usd_per_pct, start) {
        (
            spend.sum(start, now_ms + 1) / rate,
            ReadingSource::Estimated,
            format!("local usage in this window ÷ your rate from {samples} readings"),
            None,
        )
    } else if latest.resets_at_ms.is_some_and(|r| r <= now_ms) && start.is_none() && !scoped {
        // The window reset and nothing ran since: honestly empty.
        (
            0.0,
            ReadingSource::Estimated,
            "no usage since the last reset".to_string(),
            None,
        )
    } else {
        return None;
    };

    let pace = measured_pace(&in_window, now_ms)
        .or_else(|| usd_per_pct.map(|rate| spend.sum(now_ms - MS_PER_HOUR, now_ms + 1) / rate));
    let runs_out = match (pace, resets) {
        _ if used >= 100.0 => None,
        (Some(p), r) if p > 0.0 => {
            let at = now_ms + ((100.0 - used) / p * MS_PER_HOUR as f64) as i64;
            r.is_none_or(|r| at < r).then_some(at)
        }
        _ => None,
    };

    Some(PlanWindow {
        kind: kind.to_string(),
        label: window_label(kind, minutes),
        used_percent: used.max(0.0),
        source,
        basis,
        resets_at_ms: resets,
        window_start_ms: start,
        observed_at_ms: observed,
        origin,
        burn_percent_per_hour: pace,
        runs_out_at_ms: runs_out,
        usd_per_percent: usd_per_pct,
        calibration_samples: samples,
    })
}

/// Percent per hour from readings in the current window over the last two
/// hours, when they are far enough apart to mean something.
fn measured_pace(in_window: &[&PlanReading], now_ms: i64) -> Option<f64> {
    let recent = in_window
        .iter()
        .filter(|r| r.first_observed_at() >= now_ms - PACE_LOOKBACK_MS);
    let first = recent.clone().min_by_key(|r| r.first_observed_at())?;
    let last = recent.max_by_key(|r| r.first_observed_at())?;
    let span = last.first_observed_at() - first.first_observed_at();
    let delta = last.used_percent - first.used_percent;
    (span >= PACE_MIN_SPAN_MS && delta > 0.0).then(|| delta / (span as f64 / MS_PER_HOUR as f64))
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;

    const H: i64 = MS_PER_HOUR;
    const NOW: i64 = 1_796_118_720_000;

    fn reading(kind: &str, pct: f64, resets: i64, observed: i64) -> PlanReading {
        PlanReading {
            first_observed_at_ms: None,
            kind: kind.into(),
            used_percent: pct,
            resets_at_ms: Some(resets),
            window_minutes: None,
            observed_at_ms: observed,
            origin: None,
        }
    }

    /// $10 every hour for the last 30 hours.
    fn hourly_spend() -> SpendSeries {
        SpendSeries::new((0..30).map(|i| (NOW - i * H - 1, 10.0)).collect())
    }

    #[test]
    fn spend_series_range_sums() {
        let s = SpendSeries::new(vec![(30, 3.0), (10, 1.0), (20, 2.0)]);
        assert_eq!(s.sum(0, 100), 6.0);
        assert_eq!(s.sum(10, 20), 1.0);
        assert_eq!(s.sum(11, 31), 5.0);
        assert_eq!(s.sum(50, 40), 0.0);
        assert_eq!(s.first_at_or_after(11), Some(20));
        assert_eq!(s.first_at_or_after(31), None);
    }

    #[test]
    fn labels() {
        assert_eq!(window_label("five_hour", None), "5h");
        assert_eq!(window_label("seven_day", None), "7d");
        assert_eq!(window_label("primary", Some(300)), "5h");
        assert_eq!(window_label("secondary", Some(10_080)), "7d");
        assert_eq!(window_label("seven_day_overage_included", None), "7d Fable");
    }

    #[test]
    fn calibration_is_the_median_dollar_per_percent() {
        let spend = hourly_spend();
        let resets = NOW + 2 * 24 * H; // weekly window started 5 days ago
        // At NOW-10h, 20 h of $10 had been spent in the window = $200.
        let a = reading("seven_day", 20.0, resets, NOW - 10 * H);
        // At NOW, $300 spent: 30 % → $10/%.
        let b = reading("seven_day", 30.0, resets, NOW);
        // A coarse 1 % reading is ignored.
        let c = reading("seven_day", 1.0, resets, NOW - 29 * H);
        let (rate, n) = calibrate(&[&a, &b, &c], 7 * 24 * H, &spend, 0).unwrap();
        assert_eq!(n, 2);
        assert!((rate - 10.0).abs() < 1e-9, "{rate}");
        // A window reaching back before the scanned data cannot calibrate.
        assert!(calibrate(&[&b], 7 * 24 * H, &spend, NOW - H).is_none());
    }

    #[test]
    fn fresh_reading_is_measured_with_a_measured_pace() {
        let spend = hourly_spend();
        let resets = NOW + 2 * H;
        let rs = [
            reading("five_hour", 40.0, resets, NOW - 60 * 60_000),
            reading("five_hour", 50.0, resets, NOW - 5 * 60_000),
        ];
        let w = &plan_windows(&rs, &spend, 0, NOW, &Calibrations::new())[0];
        assert_eq!(w.label, "5h");
        assert_eq!(w.source, ReadingSource::Measured);
        assert_eq!(w.used_percent, 50.0);
        assert_eq!(w.resets_at_ms, Some(resets));
        // 10 points in 55 min ≈ 10.9 %/h → 50 % left lasts ~4.6 h > reset.
        let pace = w.burn_percent_per_hour.unwrap();
        assert!((pace - 10.909).abs() < 0.01, "{pace}");
        assert_eq!(w.runs_out_at_ms, None, "lasts until the reset");
    }

    #[test]
    fn fast_pace_projects_a_run_out_before_reset() {
        let spend = SpendSeries::default();
        let resets = NOW + 3 * H;
        let rs = [
            reading("five_hour", 60.0, resets, NOW - 30 * 60_000),
            reading("five_hour", 80.0, resets, NOW - 2 * 60_000),
        ];
        let w = &plan_windows(&rs, &spend, 0, NOW, &Calibrations::new())[0];
        // ~42.9 %/h, 20 % left → ~28 min.
        let eta = w.runs_out_at_ms.unwrap() - NOW;
        assert!((27 * 60_000..30 * 60_000).contains(&eta), "{eta}");
    }

    #[test]
    fn stale_reading_is_extrapolated_with_the_calibration() {
        let spend = hourly_spend();
        let resets = NOW + 2 * 24 * H;
        // Calibration: $10 per % (see above). Newest reading 3 h old at 27 %.
        let rs = [
            reading("seven_day", 20.0, resets, NOW - 10 * H),
            reading("seven_day", 27.0, resets, NOW - 3 * H),
        ];
        let w = &plan_windows(&rs, &spend, 0, NOW, &Calibrations::new())[0];
        assert_eq!(w.source, ReadingSource::Extrapolated);
        assert_eq!(w.calibration_samples, 2);
        // 27 % + $30 since ÷ rate.
        let rate = w.usd_per_percent.unwrap();
        assert!((w.used_percent - (27.0 + 30.0 / rate)).abs() < 1e-9);
        assert!(w.basis.contains("calibrate"));
    }

    #[test]
    fn expired_weekly_window_rolls_forward_and_is_estimated() {
        let spend = hourly_spend();
        let week = 7 * 24 * H;
        // Window ended 2 h ago; reading from 8 h ago at 26 % ($10/% given
        // that $... see calibration). The new window started 2 h ago.
        let old_resets = NOW - 2 * H;
        let rs = [reading("seven_day", 26.0, old_resets, NOW - 8 * H)];
        // Coverage only needs the old window's start for calibration.
        let w = &plan_windows(&rs, &spend, old_resets - week, NOW, &Calibrations::new())[0];
        assert_eq!(w.source, ReadingSource::Estimated);
        assert_eq!(w.resets_at_ms, Some(old_resets + week));
        assert_eq!(w.window_start_ms, Some(old_resets));
        // $20 in the new window at the calibrated rate.
        let rate = w.usd_per_percent.unwrap();
        assert!((w.used_percent - 20.0 / rate).abs() < 1e-9);
    }

    #[test]
    fn rolling_window_without_usage_since_reset_is_empty_and_unknown_without_data() {
        let spend = SpendSeries::new(vec![(NOW - 10 * H, 5.0)]);
        let rs = [reading("five_hour", 70.0, NOW - 3 * H, NOW - 4 * H)];
        let w = &plan_windows(&rs, &spend, 0, NOW, &Calibrations::new())[0];
        assert_eq!(w.used_percent, 0.0);
        assert_eq!(w.resets_at_ms, None);
        assert!(w.basis.contains("no usage"));

        // Usage after the reset starts a new 5 h window there — but with no
        // calibration there is nothing honest to say about its percentage.
        let spend = SpendSeries::new(vec![(NOW - 10 * H, 5.0), (NOW - H, 5.0)]);
        assert!(plan_windows(&rs, &spend, 0, NOW, &Calibrations::new()).is_empty());

        // With a calibrating reading ($5 at 50 % → $0.10/%), it is estimated
        // from the first request after the reset.
        let spend = SpendSeries::new(vec![(NOW - 7 * H, 5.0), (NOW - H, 2.0)]);
        let rs = [reading("five_hour", 50.0, NOW - 3 * H, NOW - 4 * H)];
        let w = &plan_windows(&rs, &spend, 0, NOW, &Calibrations::new())[0];
        assert_eq!(w.source, ReadingSource::Estimated);
        assert_eq!(w.window_start_ms, Some(NOW - H));
        assert_eq!(w.resets_at_ms, Some(NOW + 4 * H));
        assert!((w.used_percent - 20.0).abs() < 1e-9, "{}", w.used_percent);
    }

    #[test]
    fn model_scoped_limit_hits_show_until_reset_and_are_never_estimated() {
        let spend = hourly_spend();
        let hit = reading("seven_day_overage_included", 100.0, NOW + H, NOW - 20 * H);
        let w = &plan_windows(
            std::slice::from_ref(&hit),
            &spend,
            0,
            NOW,
            &Calibrations::new(),
        )[0];
        assert_eq!(w.label, "7d Fable");
        assert_eq!(w.used_percent, 100.0);
        assert_eq!(w.source, ReadingSource::Measured);
        assert_eq!(w.usd_per_percent, None);
        // After its reset it disappears rather than being guessed.
        let gone = reading("seven_day_overage_included", 100.0, NOW - H, NOW - 20 * H);
        assert!(plan_windows(&[gone], &spend, 0, NOW, &Calibrations::new()).is_empty());
    }

    #[test]
    fn a_prior_calibration_estimates_a_window_without_readings() {
        let spend = hourly_spend();
        let week = 7 * 24 * H;
        // A reading from last week that the scanned range cannot calibrate
        // (its window starts before coverage) — the prior carries the rate.
        let old = reading("seven_day", 80.0, NOW - 2 * H, NOW - 3 * H);
        let mut prior = Calibrations::new();
        prior.insert(
            "seven_day".into(),
            Calibration {
                usd_per_percent: 4.0,
                samples: 7,
                updated_at_ms: NOW - 3 * H,
            },
        );
        let w = &plan_windows(
            std::slice::from_ref(&old),
            &spend,
            NOW - week + H,
            NOW,
            &prior,
        )[0];
        assert_eq!(w.source, ReadingSource::Estimated);
        assert_eq!(w.calibration_samples, 7);
        // $20 since the reset 2 h ago at $4/% = 5 %.
        assert!((w.used_percent - 5.0).abs() < 1e-9, "{}", w.used_percent);
        // Pace: $10 in the last hour = 2.5 %/h.
        assert!((w.burn_percent_per_hour.unwrap() - 2.5).abs() < 1e-9);

        // A zero rate in the persisted log is ignored, not divided by.
        prior.get_mut("seven_day").unwrap().usd_per_percent = 0.0;
        for w in plan_windows(&[old], &spend, NOW - week + H, NOW, &prior) {
            assert!(w.used_percent.is_finite(), "{w:?}");
        }
    }

    #[test]
    fn a_real_reading_wins_and_the_estimate_is_only_the_fallback() {
        let spend = hourly_spend();
        let resets = NOW + 2 * 24 * H;
        let probe = |pct: f64, at: i64| PlanReading {
            origin: Some("claude probe".into()),
            ..reading("seven_day", pct, resets, at)
        };
        // Fresh probe reading → shown as measured, with its origin.
        let w = &plan_windows(
            &[probe(20.0, NOW - 10 * H), probe(31.0, NOW - 5 * 60_000)],
            &spend,
            0,
            NOW,
            &Calibrations::new(),
        )[0];
        assert_eq!(w.source, ReadingSource::Measured);
        assert_eq!(w.used_percent, 31.0);
        assert_eq!(w.origin.as_deref(), Some("claude probe"));
        // Only an old reading → extrapolated from it, origin kept.
        let w = &plan_windows(
            &[probe(20.0, NOW - 10 * H)],
            &spend,
            0,
            NOW,
            &Calibrations::new(),
        )[0];
        assert_eq!(w.source, ReadingSource::Extrapolated);
        assert_eq!(w.origin.as_deref(), Some("claude probe"));
        // No reading in this window at all → estimate, no origin.
        let mut prior = Calibrations::new();
        prior.insert(
            "seven_day".into(),
            Calibration {
                usd_per_percent: 10.0,
                samples: 4,
                updated_at_ms: 0,
            },
        );
        let old = probe(90.0, NOW - 9 * 24 * H);
        let w = &plan_windows(
            &[PlanReading {
                resets_at_ms: Some(NOW - 2 * 24 * H),
                ..old
            }],
            &spend,
            NOW - 7 * 24 * H,
            NOW,
            &prior,
        )[0];
        assert_eq!(w.source, ReadingSource::Estimated);
        assert_eq!(w.origin, None);
    }

    #[test]
    fn compaction_keeps_first_sighting_and_latest_confirmation() {
        let r = |pct, at| reading("five_hour", pct, NOW, at);
        let out = compact_readings(&[r(10.0, 3), r(10.0, 1), r(11.0, 2), r(9.0, -5)], 0);
        let got: Vec<(f64, i64, i64)> = out
            .iter()
            .map(|r| (r.used_percent, r.first_observed_at(), r.observed_at_ms))
            .collect();
        assert_eq!(got, [(11.0, 2, 2), (10.0, 1, 3)]);
        assert_eq!(compact_readings(&out, 3)[0].first_observed_at(), 1);
    }

    #[test]
    fn a_repeated_poll_keeps_the_window_measured() {
        let reset = NOW + 2 * H;
        let readings = compact_readings(
            &[
                reading("five_hour", 40.0, reset, NOW - H),
                reading("five_hour", 40.0, reset, NOW),
            ],
            0,
        );
        let w = &plan_windows(&readings, &hourly_spend(), 0, NOW, &Calibrations::new())[0];
        assert!(w.usd_per_percent.is_some());
        assert_eq!(w.source, ReadingSource::Measured);
        assert_eq!(w.used_percent, 40.0);
        assert_eq!(w.observed_at_ms, Some(NOW));
    }

    #[test]
    fn spend_without_a_reset_is_measured() {
        let r = PlanReading {
            resets_at_ms: None,
            origin: Some("codex app-server".into()),
            ..reading("spend_limit", 42.0, NOW, NOW)
        };
        let w = &plan_windows(&[r], &hourly_spend(), 0, NOW, &Calibrations::new())[0];
        assert_eq!(w.source, ReadingSource::Measured);
        assert_eq!(w.used_percent, 42.0);
        assert_eq!(w.resets_at_ms, None);
        assert_eq!(w.observed_at_ms, Some(NOW));
        assert_eq!(w.origin.as_deref(), Some("codex app-server"));
    }
}
