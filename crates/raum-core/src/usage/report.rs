//! Aggregation: records → windows, days, projects, models, budgets.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::config::UsageConfig;
use super::plan::{Calibrations, SpendSeries, compact_readings, plan_windows};
use super::pricing::{ModelPrice, PriceTable};
use super::scan::{SourceMeta, UsageScanner};
use super::time::{LocalClock, MS_PER_DAY, MS_PER_HOUR};
use super::types::{
    BillingInfo, BudgetLevel, BudgetStatus, ChatUsage, ContextFill, CostKind, DayUsage,
    HarnessUsage, LimitObservation, LiveSourceStatus, ModelUsage, PlanReading, ProjectUsage,
    ProviderLimit, Usage, UsageReport, UsageTotals, UsageWindow, WindowUsage,
};
use crate::agent::AgentKind;

pub const FIVE_HOURS_MS: i64 = 5 * MS_PER_HOUR;
pub const WEEK_MS: i64 = 7 * MS_PER_DAY;
/// Local calendar days in [`HarnessUsage::daily`].
pub const HISTORY_DAYS: i64 = 7;
/// Harnesses that have usage to report, in display order.
pub const USAGE_KINDS: [AgentKind; 3] =
    [AgentKind::ClaudeCode, AgentKind::Codex, AgentKind::OpenCode];

/// Oldest instant a refresh at `now_ms` has to keep records for.
#[must_use]
pub fn horizon_ms(now_ms: i64, clock: &LocalClock) -> i64 {
    let oldest_day = clock.day_start(clock.day_number(now_ms) - (HISTORY_DAYS - 1));
    (now_ms - WEEK_MS).min(oldest_day)
}

/// Inputs every aggregation needs besides the records.
#[derive(Debug, Clone, Copy)]
pub struct ReportContext<'a> {
    pub now_ms: i64,
    /// The local calendar: "today" and the daily buckets follow it.
    pub clock: &'a LocalClock,
    pub config: &'a UsageConfig,
    pub prices: &'a PriceTable,
}

/// Judge `totals` against a token and/or USD budget. `None` when neither is
/// set. With both set, the one further along decides.
#[must_use]
pub fn evaluate_budget(
    totals: &UsageTotals,
    tokens_limit: Option<u64>,
    usd_limit: Option<f64>,
    warn_percent: u8,
) -> Option<BudgetStatus> {
    let tokens_limit = tokens_limit.filter(|t| *t > 0);
    let usd_limit = usd_limit.filter(|u| u.is_finite() && *u > 0.0);
    if tokens_limit.is_none() && usd_limit.is_none() {
        return None;
    }
    let tokens_percent = tokens_limit.map(|l| totals.fresh_tokens as f64 / l as f64 * 100.0);
    let usd_percent = usd_limit.map(|l| totals.cost_usd / l * 100.0);
    let percent = tokens_percent
        .into_iter()
        .chain(usd_percent)
        .fold(0.0_f64, f64::max);
    let level = if percent >= 100.0 {
        BudgetLevel::Over
    } else if percent >= f64::from(warn_percent) {
        BudgetLevel::Warn
    } else {
        BudgetLevel::Ok
    };
    Some(BudgetStatus {
        tokens_limit,
        usd_limit,
        tokens_percent,
        usd_percent,
        percent,
        level,
    })
}

/// Provider limits still worth showing at `now_ms`: windows whose reset time
/// has passed say nothing about the current window and are dropped.
#[must_use]
pub fn current_limits(obs: Option<&LimitObservation>, now_ms: i64) -> Vec<ProviderLimit> {
    obs.map(|o| {
        o.limits
            .iter()
            .filter(|l| l.resets_at_ms.is_none_or(|r| r > now_ms))
            .cloned()
            .collect()
    })
    .unwrap_or_default()
}

/// Per-harness inputs besides the records, gathered by the caller.
#[derive(Debug, Clone, Default)]
pub struct HarnessContext {
    /// Harness binary found on `PATH`.
    pub installed: bool,
    pub billing: BillingInfo,
    /// Plan readings from outside the transcripts (Claude status-line taps).
    pub extra_readings: Vec<PlanReading>,
    /// Calibrations learned earlier, per window kind.
    pub prior: Calibrations,
    pub live_source: Option<LiveSourceStatus>,
}

/// A harness session to report per-chat usage for.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    pub raum_session_id: Option<String>,
    pub kind: AgentKind,
    pub harness_session_id: String,
    /// Exact context fill from the harness (Claude status line), preferred
    /// over the transcript-derived estimate when newer.
    pub exact_context: Option<ContextFill>,
}

/// `(session id, cwd)` — the unit a raum project is resolved for.
type SourceKey = (Option<Arc<str>>, Option<Arc<str>>);

/// Prices a record, caching the table lookup per model id.
struct Pricer<'a> {
    table: &'a PriceTable,
    cache: HashMap<Arc<str>, Option<ModelPrice>>,
}

impl Pricer<'_> {
    fn cost(&mut self, usage: &Usage) -> CostKind {
        if let Some(usd) = usage.cost_usd {
            return CostKind::Reported(usd);
        }
        let Some(model) = usage.model.as_ref() else {
            return CostKind::Unpriced;
        };
        let table = self.table;
        let price = *self
            .cache
            .entry(model.clone())
            .or_insert_with(|| table.lookup(model));
        price.map_or(CostKind::Unpriced, |p| CostKind::Estimated(p.cost(usage)))
    }
}

/// Aggregate one harness's records.
///
/// `records` may contain the same API call more than once (streamed blocks
/// across files, forked sessions, a message present in both OpenCode
/// layouts); calls with a known identity are counted once.
/// `project_of` attributes a record's session / directory to a raum project;
/// it is called once per distinct `(session, cwd)` pair.
///
/// `readings` are the plan readings from the transcripts; together with
/// `hctx.extra_readings` they become [`HarnessUsage::plan_windows`].
pub fn summarize<'a>(
    kind: AgentKind,
    hctx: &HarnessContext,
    records: impl Iterator<Item = (&'a SourceMeta, &'a Usage)>,
    readings: &[PlanReading],
    limits: Option<&LimitObservation>,
    ctx: &ReportContext<'_>,
    project_of: &mut dyn FnMut(&SourceMeta) -> Option<String>,
) -> HarnessUsage {
    let now = ctx.now_ms;
    let clock = ctx.clock;
    let five_start = now - FIVE_HOURS_MS;
    let today_start = clock.day_start_ms(now);
    let week_start = now - WEEK_MS;
    // Days are local calendar dates: across a daylight-saving change one
    // of them lasts 23 or 25 hours.
    let first_day_number = clock.day_number(now) - (HISTORY_DAYS - 1);
    let first_day = clock.day_start(first_day_number);

    let mut pricer = Pricer {
        table: ctx.prices,
        cache: HashMap::new(),
    };
    let mut seen: HashSet<u64> = HashSet::new();
    let mut five = UsageTotals::default();
    let mut today = UsageTotals::default();
    let mut week = UsageTotals::default();
    let mut days = vec![UsageTotals::default(); HISTORY_DAYS as usize];
    let mut projects: HashMap<Option<String>, UsageTotals> = HashMap::new();
    let mut models: HashMap<Arc<str>, (bool, UsageTotals)> = HashMap::new();
    let mut project_cache: HashMap<SourceKey, Option<String>> = HashMap::new();
    let unknown_model: Arc<str> = Arc::from("unknown");
    let mut spend: Vec<(i64, f64)> = Vec::new();

    for (meta, usage) in records {
        let ts = usage.timestamp_ms;
        if ts < week_start.min(first_day) {
            continue;
        }
        if let Some(key) = usage.dedupe_key
            && !seen.insert(key)
        {
            continue;
        }
        let cost = pricer.cost(usage);
        if let CostKind::Reported(usd) | CostKind::Estimated(usd) = cost {
            spend.push((ts, usd));
        }
        if ts >= five_start {
            five.add(usage, cost);
        }
        if ts >= today_start {
            today.add(usage, cost);
        }
        if ts >= first_day {
            let idx = clock.day_number(ts) - first_day_number;
            if let Some(bucket) = usize::try_from(idx).ok().and_then(|i| days.get_mut(i)) {
                bucket.add(usage, cost);
            }
        }
        if ts >= week_start {
            week.add(usage, cost);
            let project = project_cache
                .entry((meta.session_id.clone(), meta.cwd.clone()))
                .or_insert_with(|| project_of(meta))
                .clone();
            projects.entry(project).or_default().add(usage, cost);
            let model = usage.model.clone().unwrap_or_else(|| unknown_model.clone());
            let entry = models
                .entry(model)
                .or_insert((true, UsageTotals::default()));
            entry.0 &= !matches!(cost, CostKind::Unpriced);
            entry.1.add(usage, cost);
        }
    }

    let budgets = ctx.config.budgets(kind);
    let warn = ctx.config.warn_percent;
    let window = |window: UsageWindow, start_ms: i64, totals: UsageTotals| {
        let budget = budgets.and_then(|b| {
            let (tokens, usd) = b.for_window(window);
            evaluate_budget(&totals, tokens, usd, warn)
        });
        WindowUsage {
            window,
            start_ms,
            totals,
            budget,
        }
    };

    let by_size = |a: &UsageTotals, b: &UsageTotals| {
        b.cost_usd
            .total_cmp(&a.cost_usd)
            .then(b.total_tokens.cmp(&a.total_tokens))
    };
    let mut projects: Vec<ProjectUsage> = projects
        .into_iter()
        .map(|(project_slug, totals)| ProjectUsage {
            project_slug,
            totals,
        })
        .collect();
    projects
        .sort_by(|a, b| by_size(&a.totals, &b.totals).then(a.project_slug.cmp(&b.project_slug)));
    let mut models: Vec<ModelUsage> = models
        .into_iter()
        .map(|(model, (priced, totals))| ModelUsage {
            model: model.to_string(),
            priced,
            totals,
        })
        .collect();
    models.sort_by(|a, b| by_size(&a.totals, &b.totals).then(a.model.cmp(&b.model)));

    let daily = days
        .into_iter()
        .enumerate()
        .map(|(i, totals)| {
            let day = first_day_number + i as i64;
            DayUsage {
                day: LocalClock::day_label(day),
                start_ms: clock.day_start(day),
                totals,
            }
        })
        .collect();

    let coverage_start = week_start.min(first_day);
    let mut all_readings = readings.to_vec();
    all_readings.extend(hctx.extra_readings.iter().cloned());
    let all_readings = compact_readings(&all_readings, now - WEEK_MS - MS_PER_DAY);
    let plan_windows = plan_windows(
        &all_readings,
        &SpendSeries::new(spend),
        coverage_start,
        now,
        &hctx.prior,
    );

    HarnessUsage {
        kind,
        installed: hctx.installed,
        five_hour: window(UsageWindow::FiveHour, five_start, five),
        today: window(UsageWindow::Today, today_start, today),
        week: window(UsageWindow::Week, week_start, week),
        daily,
        projects,
        models,
        provider_limits: current_limits(limits, now),
        billing: hctx.billing.clone(),
        plan_windows,
        live_source: hctx.live_source.clone(),
    }
}

/// Per-chat usage for `requests`, using the scanner's whole-session totals
/// and, for plan shares, each harness's current plan windows.
pub fn build_chats(
    scanner: &UsageScanner,
    requests: &[ChatRequest],
    harnesses: &[HarnessUsage],
    prices: &PriceTable,
) -> Vec<ChatUsage> {
    let mut pricer = Pricer {
        table: prices,
        cache: HashMap::new(),
    };
    let spend = session_spend(scanner, requests, harnesses, &mut pricer);
    let mut out = Vec::new();
    for req in requests {
        let summary = scanner.session_summary(req.kind, &req.harness_session_id);
        if summary.is_none() && req.exact_context.is_none() {
            continue;
        }
        let mut totals = UsageTotals::default();
        let mut model = None;
        let mut context = None;
        if let Some(s) = &summary {
            for u in &s.by_model {
                let cost = pricer.cost(u);
                totals.add(u, cost);
            }
            totals.calls = s.calls;
            totals.first_ms = None;
            model = s.latest_model().map(str::to_string);
            context.clone_from(&s.context);
        }
        if let Some(exact) = &req.exact_context
            && context
                .as_ref()
                .is_none_or(|c| c.observed_at_ms <= exact.observed_at_ms + 60_000)
        {
            context = Some(exact.clone());
        }
        // Share of each calibrated plan window this session used.
        let mut plan_share = Vec::new();
        if let Some(h) = harnesses.iter().find(|h| h.kind == req.kind)
            && let Some(series) = spend.get(&(req.kind, req.harness_session_id.as_str()))
        {
            for w in &h.plan_windows {
                let (Some(rate), Some(start)) = (w.usd_per_percent, w.window_start_ms) else {
                    continue;
                };
                let usd = series.sum(start, i64::MAX);
                if usd > 0.0 {
                    plan_share.push((w.label.clone(), usd / rate));
                }
            }
        }
        out.push(ChatUsage {
            raum_session_id: req.raum_session_id.clone(),
            harness_session_id: req.harness_session_id.clone(),
            kind: req.kind,
            model,
            totals,
            context,
            plan_share,
        });
    }
    out
}

/// Priced spend of each requested session since the oldest calibrated plan
/// window of its harness began — one pass over each harness's records
/// instead of one per chat and window. A call seen twice within a session
/// (streamed lines, copied history) counts once.
fn session_spend<'r>(
    scanner: &UsageScanner,
    requests: &'r [ChatRequest],
    harnesses: &[HarnessUsage],
    pricer: &mut Pricer<'_>,
) -> HashMap<(AgentKind, &'r str), SpendSeries> {
    /// Calls already counted, and `(timestamp, usd)` points.
    type Points = (HashSet<u64>, Vec<(i64, f64)>);
    let mut points: HashMap<(AgentKind, &'r str), Points> = HashMap::new();
    for h in harnesses {
        let Some(oldest) = h
            .plan_windows
            .iter()
            .filter(|w| w.usd_per_percent.is_some())
            .filter_map(|w| w.window_start_ms)
            .min()
        else {
            continue;
        };
        let wanted: HashSet<&'r str> = requests
            .iter()
            .filter(|r| r.kind == h.kind)
            .map(|r| r.harness_session_id.as_str())
            .collect();
        if wanted.is_empty() {
            continue;
        }
        for (meta, u) in scanner.records(h.kind) {
            if u.timestamp_ms < oldest {
                continue;
            }
            let Some(&id) = meta.session_id.as_deref().and_then(|id| wanted.get(id)) else {
                continue;
            };
            let (seen, series) = points.entry((h.kind, id)).or_default();
            if u.dedupe_key.is_some_and(|k| !seen.insert(k)) {
                continue;
            }
            if let CostKind::Reported(usd) | CostKind::Estimated(usd) = pricer.cost(u) {
                series.push((u.timestamp_ms, usd));
            }
        }
    }
    points
        .into_iter()
        .map(|(key, (_, series))| (key, SpendSeries::new(series)))
        .collect()
}

/// Build the full report from a refreshed scanner. `harness_ctx` supplies
/// each harness's installed flag, billing and extra readings (missing kinds
/// get defaults); `chats` lists the sessions to report per-chat usage for.
pub fn build_report(
    scanner: &UsageScanner,
    ctx: &ReportContext<'_>,
    harness_ctx: &[(AgentKind, HarnessContext)],
    chats: &[ChatRequest],
    project_of: &mut dyn FnMut(&SourceMeta) -> Option<String>,
) -> UsageReport {
    let default_ctx = HarnessContext::default();
    let harnesses: Vec<HarnessUsage> = if ctx.config.enabled {
        USAGE_KINDS
            .iter()
            .map(|&kind| {
                let hctx = harness_ctx
                    .iter()
                    .find(|(k, _)| *k == kind)
                    .map_or(&default_ctx, |(_, c)| c);
                summarize(
                    kind,
                    hctx,
                    scanner.records(kind),
                    &scanner.readings(kind),
                    scanner.latest_limits(kind),
                    ctx,
                    project_of,
                )
            })
            .collect()
    } else {
        Vec::new()
    };
    let chats = if ctx.config.enabled {
        build_chats(scanner, chats, &harnesses, ctx.prices)
    } else {
        Vec::new()
    };
    UsageReport {
        generated_at_ms: ctx.now_ms,
        enabled: ctx.config.enabled,
        warn_percent: ctx.config.warn_percent,
        utc_offset_minutes: ctx.clock.offset_at(ctx.now_ms),
        harnesses,
        chats,
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;
    use crate::usage::time::parse_rfc3339_ms;

    const H: i64 = MS_PER_HOUR;

    fn ts(s: &str) -> i64 {
        parse_rfc3339_ms(s).unwrap()
    }

    fn rec(at: &str, model: &str, input: u64, output: u64, key: Option<u64>) -> Usage {
        Usage {
            timestamp_ms: ts(at),
            model: Some(Arc::from(model)),
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cache_write_1h_tokens: 0,
            cost_usd: None,
            dedupe_key: key,
        }
    }

    fn meta(session: &str, cwd: &str) -> SourceMeta {
        SourceMeta {
            session_id: Some(Arc::from(session)),
            cwd: Some(Arc::from(cwd)),
        }
    }

    #[test]
    fn budget_levels_and_thresholds() {
        let totals = UsageTotals {
            total_tokens: 800_000,
            fresh_tokens: 800,
            cost_usd: 5.0,
            ..UsageTotals::default()
        };
        assert_eq!(evaluate_budget(&totals, None, None, 80), None);
        // Zero / negative budgets count as unset.
        assert_eq!(evaluate_budget(&totals, Some(0), Some(-1.0), 80), None);

        let s = evaluate_budget(&totals, Some(1000), None, 80).unwrap();
        assert!((s.percent - 80.0).abs() < 1e-9);
        assert_eq!(s.level, BudgetLevel::Warn, "exactly at the threshold warns");
        let s = evaluate_budget(&totals, Some(1001), None, 80).unwrap();
        assert_eq!(s.level, BudgetLevel::Ok);
        let s = evaluate_budget(&totals, Some(800), None, 80).unwrap();
        assert_eq!(s.level, BudgetLevel::Over, "100 % is over");
        // Both set: the further-along one decides.
        let s = evaluate_budget(&totals, Some(100_000), Some(5.5), 80).unwrap();
        assert!((s.usd_percent.unwrap() - 90.909).abs() < 1e-3);
        assert!((s.tokens_percent.unwrap() - 0.8).abs() < 1e-9);
        assert_eq!(s.level, BudgetLevel::Warn);
        // A custom threshold.
        let s = evaluate_budget(&totals, Some(1000), None, 90).unwrap();
        assert_eq!(s.level, BudgetLevel::Ok);
    }

    #[test]
    fn windows_days_projects_models_and_dedupe() {
        let now = ts("2026-12-01T12:00:00Z");
        let mut config = UsageConfig::default();
        config.claude_code.five_hour_tokens = Some(1000);
        config.claude_code.weekly_usd = Some(1.0);
        let prices = PriceTable::builtin();
        let ctx = ReportContext {
            now_ms: now,
            clock: &LocalClock::fixed(60),
            config: &config,
            prices: &prices,
        };
        let a = meta("s1", "/repo");
        let b = meta("s2", "/elsewhere");
        let records = [
            // In the 5h window, today, week. Duplicate key appears twice.
            (
                &a,
                rec(
                    "2026-12-01T11:00:00Z",
                    "claude-sonnet-5-5",
                    400,
                    100,
                    Some(1),
                ),
            ),
            (
                &a,
                rec(
                    "2026-12-01T11:00:01Z",
                    "claude-sonnet-5-5",
                    400,
                    100,
                    Some(1),
                ),
            ),
            // Today (local CET day started 2026-11-30T23:00Z) but not 5h.
            (
                &b,
                rec("2026-11-30T23:30:00Z", "mystery-model", 1000, 0, None),
            ),
            // Yesterday local, still in the week.
            (
                &a,
                rec(
                    "2026-11-30T22:30:00Z",
                    "claude-sonnet-5-5",
                    1_000_000,
                    0,
                    Some(2),
                ),
            ),
            // Eight days ago: outside everything.
            (
                &a,
                rec("2026-11-23T11:00:00Z", "claude-sonnet-5-5", 5, 5, Some(3)),
            ),
        ];
        let mut calls = 0;
        let mut project_of = |m: &SourceMeta| {
            calls += 1;
            (m.cwd.as_deref() == Some("/repo")).then(|| "raum".to_string())
        };
        let hctx = HarnessContext {
            installed: true,
            ..HarnessContext::default()
        };
        let h = summarize(
            AgentKind::ClaudeCode,
            &hctx,
            records.iter().map(|(m, u)| (*m, u)),
            &[],
            None,
            &ctx,
            &mut project_of,
        );
        assert_eq!(calls, 2, "project lookup cached per (session, cwd)");

        assert_eq!(
            h.five_hour.totals.total_tokens, 500,
            "duplicate counted once"
        );
        assert_eq!(h.five_hour.totals.calls, 1);
        let fb = h.five_hour.budget.as_ref().unwrap();
        assert!((fb.percent - 50.0).abs() < 1e-9);
        assert_eq!(fb.level, BudgetLevel::Ok);

        assert_eq!(h.today.totals.total_tokens, 1500);
        assert!(h.today.budget.is_none(), "no daily budget set");
        assert_eq!(h.today.totals.unpriced_tokens, 1000);

        assert_eq!(h.week.totals.total_tokens, 1_001_500);
        // 1M sonnet input = $2.00 → 200 % of the $1 weekly budget.
        let wb = h.week.budget.as_ref().unwrap();
        assert_eq!(wb.level, BudgetLevel::Over);
        assert!(h.week.totals.cost_estimated);

        assert_eq!(h.daily.len(), 7);
        assert_eq!(h.daily[6].day, "2026-12-01");
        assert_eq!(h.daily[6].totals.total_tokens, 1500);
        assert_eq!(h.daily[5].day, "2026-11-30");
        assert_eq!(h.daily[5].totals.total_tokens, 1_000_000);
        assert_eq!(h.daily[0].day, "2026-11-25");

        assert_eq!(h.projects[0].project_slug.as_deref(), Some("raum"));
        assert_eq!(h.projects[0].totals.total_tokens, 1_000_500);
        assert_eq!(h.projects[1].project_slug, None);

        assert_eq!(h.models[0].model, "claude-sonnet-5-5");
        assert!(h.models[0].priced);
        assert_eq!(h.models[1].model, "mystery-model");
        assert!(!h.models[1].priced);
    }

    #[test]
    fn reported_cost_is_not_repriced() {
        let now = ts("2026-12-01T12:00:00Z");
        let config = UsageConfig::default();
        let prices = PriceTable::builtin();
        let ctx = ReportContext {
            now_ms: now,
            clock: &LocalClock::fixed(0),
            config: &config,
            prices: &prices,
        };
        let mut u = rec(
            "2026-12-01T11:00:00Z",
            "claude-sonnet-5-5",
            1_000_000,
            0,
            None,
        );
        u.cost_usd = Some(0.0);
        let m = SourceMeta::default();
        let h = summarize(
            AgentKind::OpenCode,
            &HarnessContext::default(),
            std::iter::once((&m, &u)),
            &[],
            None,
            &ctx,
            &mut |_| None,
        );
        assert_eq!(h.five_hour.totals.cost_usd, 0.0);
        assert!(!h.five_hour.totals.cost_estimated);
    }

    #[test]
    fn expired_provider_windows_are_dropped() {
        let limit = |label: &str, resets: Option<i64>| ProviderLimit {
            label: label.into(),
            kind: label.into(),
            used_percent: Some(10.0),
            resets_at_ms: resets,
            window_minutes: None,
            reached: false,
            observed_at_ms: 0,
        };
        let obs = LimitObservation {
            observed_at_ms: 0,
            limits: vec![
                limit("5h", Some(50)),
                limit("7d", Some(500)),
                limit("x", None),
            ],
            ..LimitObservation::default()
        };
        let kept: Vec<String> = current_limits(Some(&obs), 100)
            .into_iter()
            .map(|l| l.label)
            .collect();
        assert_eq!(kept, ["7d", "x"]);
        assert!(current_limits(None, 100).is_empty());
    }

    #[test]
    fn plan_windows_billing_and_chats_from_a_scanner() {
        use crate::usage::scan::UsageSources;
        use crate::usage::time::{MS_PER_DAY, format_rfc3339_ms};
        use crate::usage::types::{BillingMode, ReadingSource};

        let now = ts("2026-12-01T12:00:00Z");
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/projects/-w");
        std::fs::create_dir_all(&dir).unwrap();
        // Two Sonnet 5.5 calls of 1M fresh input tokens ($2 each) in session s1.
        let line = |at: i64, id: &str| {
            format!(
                r#"{{"type":"assistant","timestamp":"{}","sessionId":"s1","cwd":"/w","requestId":"r{id}","message":{{"id":"m{id}","model":"claude-sonnet-5-5","usage":{{"input_tokens":1000000,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}}}}"#,
                format_rfc3339_ms(at)
            )
        };
        std::fs::write(
            dir.join("s1.jsonl"),
            format!(
                "{}
{}
",
                line(now - 2 * H, "1"),
                line(now - H, "2")
            ),
        )
        .unwrap();
        let mut scanner = UsageScanner::new(UsageSources::under_home(home.path()));
        scanner.refresh(
            &[AgentKind::ClaudeCode],
            horizon_ms(now, &LocalClock::fixed(0)),
        );

        let config = UsageConfig::default();
        let prices = PriceTable::builtin();
        let ctx = ReportContext {
            now_ms: now,
            clock: &LocalClock::fixed(0),
            config: &config,
            prices: &prices,
        };
        // A status-line reading half an hour ago: weekly window at 10 %,
        // resetting in 3 days → $4 so far ⇒ $0.40 per percent.
        let reading = PlanReading {
            first_observed_at_ms: None,
            kind: "seven_day".into(),
            used_percent: 10.0,
            resets_at_ms: Some(now + 3 * MS_PER_DAY),
            window_minutes: None,
            observed_at_ms: now - 30 * 60_000,
            origin: None,
        };
        let hctx = HarnessContext {
            installed: true,
            billing: BillingInfo {
                mode: BillingMode::Subscription,
                plan: Some("Max 20x".into()),
                source: "test".into(),
                credits_balance: None,
            },
            extra_readings: vec![reading],
            prior: Calibrations::new(),
            live_source: None,
        };
        let chats = [ChatRequest {
            raum_session_id: Some("raum-1".into()),
            kind: AgentKind::ClaudeCode,
            harness_session_id: "s1".into(),
            exact_context: None,
        }];
        let report = build_report(
            &scanner,
            &ctx,
            &[(AgentKind::ClaudeCode, hctx)],
            &chats,
            &mut |_| None,
        );
        let claude = &report.harnesses[0];
        assert_eq!(claude.billing.mode, BillingMode::Subscription);
        let w = &claude.plan_windows[0];
        assert_eq!(w.label, "7d");
        // 30 min old → extrapolated; nothing was used since, so still 10 %.
        assert_eq!(w.source, ReadingSource::Extrapolated);
        assert!((w.used_percent - 10.0).abs() < 1e-9);
        assert!((w.usd_per_percent.unwrap() - 0.4).abs() < 1e-9);
        // Pace from the last hour's $2 → 5 %/h; 90 % left ≈ 18 h < 3 days.
        assert!((w.burn_percent_per_hour.unwrap() - 5.0).abs() < 1e-9);
        let eta = w.runs_out_at_ms.unwrap() - now;
        assert_eq!(eta, 18 * H);

        let chat = &report.chats[0];
        assert_eq!(chat.raum_session_id.as_deref(), Some("raum-1"));
        assert_eq!(chat.totals.fresh_tokens, 2_000_000);
        assert_eq!(chat.totals.calls, 2);
        assert!((chat.totals.cost_usd - 4.0).abs() < 1e-9);
        assert_eq!(chat.model.as_deref(), Some("claude-sonnet-5-5"));
        assert!(chat.context.as_ref().unwrap().estimated);
        assert_eq!(chat.plan_share.len(), 1);
        assert_eq!(chat.plan_share[0].0, "7d");
        assert!((chat.plan_share[0].1 - 10.0).abs() < 1e-9);

        // raum saves the report for the next launch's first paint; it must
        // read back exactly as it was written.
        let saved = serde_json::to_vec(&report).unwrap();
        assert_eq!(
            serde_json::from_slice::<UsageReport>(&saved).unwrap(),
            report
        );
    }

    #[test]
    fn horizon_covers_week_and_seven_local_days() {
        let now = ts("2026-12-01T12:00:00Z");
        assert_eq!(horizon_ms(now, &LocalClock::fixed(0)), now - WEEK_MS);
        assert!(horizon_ms(now, &LocalClock::fixed(60)) <= ts("2026-11-24T23:00:00Z"));
    }

    #[test]
    fn daily_buckets_follow_local_dates_across_a_daylight_saving_change() {
        // Berlin, two days after summer time ended (25 Oct 2026); the
        // offset now is +60, but records before the change were at +120.
        let clock = crate::usage::time::tests::berlin_autumn_2026();
        let now = ts("2026-10-27T12:00:00Z");
        let config = UsageConfig::default();
        let prices = PriceTable::builtin();
        let ctx = ReportContext {
            now_ms: now,
            clock: &clock,
            config: &config,
            prices: &prices,
        };
        let m = meta("s1", "/w");
        let records = [
            // 00:30 CEST on the 25th (23:30 on the 24th at today's +60).
            rec("2026-10-24T22:30:00Z", "claude-sonnet-5-5", 100, 0, Some(1)),
            // 00:30 CET on the 26th.
            rec("2026-10-25T23:30:00Z", "claude-sonnet-5-5", 10, 0, Some(2)),
        ];
        let h = summarize(
            AgentKind::ClaudeCode,
            &HarnessContext::default(),
            records.iter().map(|u| (&m, u)),
            &[],
            None,
            &ctx,
            &mut |_| None,
        );
        let days: Vec<(&str, i64, u64)> = h
            .daily
            .iter()
            .map(|d| (d.day.as_str(), d.start_ms, d.totals.total_tokens))
            .collect();
        assert_eq!(days[3], ("2026-10-24", ts("2026-10-23T22:00:00Z"), 0));
        assert_eq!(days[4], ("2026-10-25", ts("2026-10-24T22:00:00Z"), 100));
        assert_eq!(days[5], ("2026-10-26", ts("2026-10-25T23:00:00Z"), 10));
        assert_eq!(days[6].0, "2026-10-27");
        assert_eq!(h.today.start_ms, ts("2026-10-26T23:00:00Z"));
        assert!(horizon_ms(now, &clock) <= ts("2026-10-20T22:00:00Z"));
    }
}
