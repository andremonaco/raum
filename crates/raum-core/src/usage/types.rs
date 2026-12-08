//! Shared value types for the usage readers and the report they feed.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::agent::AgentKind;

/// One billable model call as recorded by a harness: a Claude Code assistant
/// message, a Codex turn (the delta between two cumulative `token_count`
/// events), or an OpenCode assistant message.
///
/// Token fields are normalised across harnesses so they can be summed:
///
/// * `input_tokens` — prompt tokens that were neither read from nor written to
///   the prompt cache (Codex reports cached tokens *inside* its input count;
///   the reader subtracts them).
/// * `output_tokens` — completion tokens, reasoning/thinking included (OpenCode
///   reports reasoning separately; the reader adds it back).
/// * `cache_read_tokens` / `cache_write_tokens` — prompt-cache hits / writes.
/// * `cache_write_1h_tokens` — the subset of `cache_write_tokens` written with
///   Anthropic's one-hour TTL, which is billed at a higher rate than the
///   default five-minute TTL. Zero for every other harness.
#[derive(Debug, Clone, PartialEq)]
pub struct Usage {
    pub timestamp_ms: i64,
    pub model: Option<Arc<str>>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_write_1h_tokens: u64,
    /// Cost the harness itself recorded for this call (OpenCode does). `None`
    /// means "estimate from the price table".
    pub cost_usd: Option<f64>,
    /// Identity of the underlying API call, so the same call seen twice (a
    /// streamed message split over several transcript lines, a forked or
    /// migrated session that copied history) is counted once.
    pub(crate) dedupe_key: Option<u64>,
}

impl Usage {
    #[must_use]
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens + self.cache_read_tokens + self.cache_write_tokens
    }

    /// Tokens the model actually processed afresh: everything except cache
    /// reads. Providers bill a cache read at 2.5–10 % of an input token, and
    /// in agent sessions cache reads are 90 %+ of the raw count, so a token
    /// budget over the raw total would mostly measure cache hits.
    #[must_use]
    pub fn fresh_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens + self.cache_write_tokens
    }
}

/// Summed usage over some set of [`Usage`] records.
///
/// `cost_usd` adds harness-recorded costs and price-table estimates;
/// `cost_estimated` is `true` as soon as any part of it is an estimate, and
/// `unpriced_tokens` counts tokens from models with no known price (their cost
/// is *not* in `cost_usd`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// `input + output + cache_read + cache_write` (the "total" ccusage
    /// reports).
    pub total_tokens: u64,
    /// `input + output + cache_write` — cache reads excluded. Token budgets
    /// are measured against this; see [`Usage::fresh_tokens`].
    pub fresh_tokens: u64,
    pub cost_usd: f64,
    pub cost_estimated: bool,
    pub unpriced_tokens: u64,
    /// Number of model calls summed.
    pub calls: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_ms: Option<i64>,
}

/// How the cost of one record was determined.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CostKind {
    /// The harness recorded it.
    Reported(f64),
    /// Derived from the price table.
    Estimated(f64),
    /// No price known for the model.
    Unpriced,
}

impl UsageTotals {
    pub fn add(&mut self, usage: &Usage, cost: CostKind) {
        self.input_tokens += usage.input_tokens;
        self.output_tokens += usage.output_tokens;
        self.cache_read_tokens += usage.cache_read_tokens;
        self.cache_write_tokens += usage.cache_write_tokens;
        self.total_tokens += usage.total_tokens();
        self.fresh_tokens += usage.fresh_tokens();
        match cost {
            CostKind::Reported(usd) => self.cost_usd += usd,
            CostKind::Estimated(usd) => {
                self.cost_usd += usd;
                self.cost_estimated = true;
            }
            CostKind::Unpriced => self.unpriced_tokens += usage.total_tokens(),
        }
        self.calls += 1;
        self.first_ms = Some(
            self.first_ms
                .map_or(usage.timestamp_ms, |t| t.min(usage.timestamp_ms)),
        );
        self.last_ms = Some(
            self.last_ms
                .map_or(usage.timestamp_ms, |t| t.max(usage.timestamp_ms)),
        );
    }

    pub fn merge(&mut self, other: &UsageTotals) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.total_tokens += other.total_tokens;
        self.fresh_tokens += other.fresh_tokens;
        self.cost_usd += other.cost_usd;
        self.cost_estimated |= other.cost_estimated;
        self.unpriced_tokens += other.unpriced_tokens;
        self.calls += other.calls;
        self.first_ms = match (self.first_ms, other.first_ms) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self.last_ms = match (self.last_ms, other.last_ms) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
}

/// A plan / rate limit the harness reported about the provider account
/// (as opposed to a budget the user set in raum).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderLimit {
    /// Short display label: `5h`, `7d`, `spend`, …
    pub label: String,
    /// Raw identifier from the harness (`primary`, `seven_day_overage_included`, …).
    pub kind: String,
    /// Share of the window consumed. `None` when the harness only says the
    /// limit was hit (Claude Code) without a percentage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_minutes: Option<i64>,
    /// The harness reported the limit as reached / requests rejected.
    pub reached: bool,
    /// When the harness wrote this observation (it is only as fresh as the
    /// last model call).
    pub observed_at_ms: i64,
}

/// One harness-reported snapshot of its provider limits (the newest
/// `quotaLimits` / `rate_limits` seen in a transcript).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LimitObservation {
    pub observed_at_ms: i64,
    pub limits: Vec<ProviderLimit>,
    /// Plan the provider reported (Codex `rate_limits.plan_type`).
    pub plan: Option<String>,
    /// Codex `rate_limits.credits.has_credits` — the account is billed by
    /// credits (pay-as-you-go) rather than by plan windows.
    pub has_credits: Option<bool>,
}

/// One measured reading of a provider plan window: "this window was N %
/// used at this moment". Claude Code's status-line `rate_limits` and Codex's
/// `rate_limits` windows are the two sources; a Claude `quotaLimits`
/// rejection is a reading of 100 %.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanReading {
    /// `five_hour`, `seven_day` (Claude), `primary`, `secondary` (Codex).
    pub kind: String,
    pub used_percent: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_minutes: Option<i64>,
    /// Most recent confirmation of this reading.
    pub observed_at_ms: i64,
    /// First observation of the same percentage in this window, for pace
    /// and calibration. Absent for an uncompacted reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_observed_at_ms: Option<i64>,
    /// Where the reading came from (`claude probe`, `codex app-server`,
    /// `status line`, `transcript`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

impl PlanReading {
    pub(crate) fn first_observed_at(&self) -> i64 {
        self.first_observed_at_ms.unwrap_or(self.observed_at_ms)
    }
}

/// How a plan-window percentage was obtained — shown next to the number so
/// an estimate never looks like a measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReadingSource {
    /// Read from the harness within the last few minutes.
    Measured,
    /// An older reading in the same window, plus local usage since then
    /// converted with the user's own calibration.
    Extrapolated,
    /// No reading in this window: local usage in the window divided by the
    /// calibration (dollars of API-equivalent usage per percent).
    Estimated,
}

/// A provider plan window as raum presents it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanWindow {
    pub kind: String,
    /// `5h`, `7d`, …
    pub label: String,
    pub used_percent: f64,
    pub source: ReadingSource,
    /// Human-readable basis, e.g. "measured 13:05" or "from 9 readings".
    pub basis: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at_ms: Option<i64>,
    /// Start of the current window, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_start_ms: Option<i64>,
    /// Time of the reading this is based on (newest in the window).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<i64>,
    /// Origin of that reading.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Percent per hour at the current pace, when it can be told.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub burn_percent_per_hour: Option<f64>,
    /// When the window hits 100 % at that pace — `None` when it would not
    /// before the reset, or the pace is unknown.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs_out_at_ms: Option<i64>,
    /// API-equivalent dollars per 1 % of this window, learned from this
    /// user's readings (`None` until there is at least one usable reading).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usd_per_percent: Option<f64>,
    /// Readings / limit hits the calibration is based on.
    pub calibration_samples: u32,
}

/// How the user pays for a harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BillingMode {
    /// A plan with usage windows (Claude Pro/Max/Team, ChatGPT plans).
    Subscription,
    /// Metered per token with an API key.
    Api,
    /// Pre-paid / pay-as-you-go credits (e.g. a credits-billed ChatGPT
    /// business workspace).
    Credits,
    /// Cost recorded per provider by the harness (OpenCode), or not
    /// determinable.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingInfo {
    pub mode: BillingMode,
    /// Plan name when known (`Max 20x`, `business`, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// What the mode was derived from.
    pub source: String,
    /// Remaining credits, when the harness reports a balance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits_balance: Option<f64>,
}

impl Default for BillingInfo {
    fn default() -> Self {
        Self {
            mode: BillingMode::Unknown,
            plan: None,
            source: "no signal".to_string(),
            credits_balance: None,
        }
    }
}

/// How full a session's context window is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextFill {
    pub used_tokens: u64,
    pub window_tokens: u64,
    pub used_percent: f64,
    /// `true` when the window size was inferred from the model id rather
    /// than reported by the harness.
    pub estimated: bool,
    pub observed_at_ms: i64,
}

/// Usage of one harness session (one chat / pane).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatUsage {
    /// raum's own session (pane) id, when raum launched it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raum_session_id: Option<String>,
    pub harness_session_id: String,
    pub kind: AgentKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Whole session (sub-agents included), not just the look-back window.
    pub totals: UsageTotals,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextFill>,
    /// Estimated share of each current plan window this session consumed,
    /// as `(window label, percent)`.
    pub plan_share: Vec<(String, f64)>,
}

/// Which window a budget applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UsageWindow {
    /// Rolling five hours ending now.
    FiveHour,
    /// The current local calendar day.
    Today,
    /// Rolling seven days ending now.
    Week,
}

/// Where usage stands against a user budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BudgetLevel {
    Ok,
    /// At or above the warn threshold (default 80 %).
    Warn,
    /// At or above 100 %. raum only warns — it never stops a session.
    Over,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetStatus {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usd_limit: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usd_percent: Option<f64>,
    /// The larger of the two percentages — the one that decides `level`.
    pub percent: f64,
    pub level: BudgetLevel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowUsage {
    pub window: UsageWindow,
    pub start_ms: i64,
    pub totals: UsageTotals,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget: Option<BudgetStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DayUsage {
    /// Local calendar day, `YYYY-MM-DD`.
    pub day: String,
    pub start_ms: i64,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUsage {
    /// raum project slug; `None` collects work outside every raum project.
    pub project_slug: Option<String>,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub model: String,
    pub priced: bool,
    pub totals: UsageTotals,
}

/// Everything raum knows about one harness's consumption.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessUsage {
    pub kind: AgentKind,
    /// Harness binary found on `PATH`. Uninstalled harnesses are not scanned.
    pub installed: bool,
    pub five_hour: WindowUsage,
    pub today: WindowUsage,
    pub week: WindowUsage,
    /// The last seven local calendar days, oldest first.
    pub daily: Vec<DayUsage>,
    /// Rolling-week usage per raum project, largest first.
    pub projects: Vec<ProjectUsage>,
    /// Rolling-week usage per model, largest first.
    pub models: Vec<ModelUsage>,
    pub provider_limits: Vec<ProviderLimit>,
    pub billing: BillingInfo,
    /// Provider plan windows (percent of the plan), measured or estimated.
    pub plan_windows: Vec<PlanWindow>,
    /// The on-demand reader of exact plan limits (Claude probe, Codex
    /// app-server), when one is configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_source: Option<LiveSourceStatus>,
}

/// State of an on-demand plan-limit reader, including what it cost: the
/// Claude probe is a real (tiny) model call whose tokens appear in no
/// transcript, so they are counted here.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveSourceStatus {
    /// `claude probe` / `codex app-server`.
    pub name: String,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_ok_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Runs in the last seven days, their tokens and list-price cost.
    pub runs_7d: u32,
    pub tokens_7d: u64,
    pub cost_usd_7d: f64,
}

/// The payload of the `usage-changed` event and the `usage_report` command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    pub generated_at_ms: i64,
    pub enabled: bool,
    pub warn_percent: u8,
    pub utc_offset_minutes: i32,
    pub harnesses: Vec<HarnessUsage>,
    /// Per-session usage for the sessions raum tracks.
    pub chats: Vec<ChatUsage>,
}

impl UsageReport {
    /// Equality ignoring the clock: `generated_at_ms` and the start of the
    /// rolling windows move on every refresh even when nothing was used, so
    /// comparing them would turn every tick into a `usage-changed` event.
    #[must_use]
    pub fn same_content(&self, other: &UsageReport) -> bool {
        self.enabled == other.enabled
            && self.warn_percent == other.warn_percent
            && self.utc_offset_minutes == other.utc_offset_minutes
            && self.chats == other.chats
            && self.harnesses.len() == other.harnesses.len()
            && self
                .harnesses
                .iter()
                .zip(&other.harnesses)
                .all(|(a, b)| a.same_content(b))
    }
}

impl HarnessUsage {
    fn same_content(&self, other: &HarnessUsage) -> bool {
        let window_eq = |a: &WindowUsage, b: &WindowUsage| {
            a.window == b.window && a.totals == b.totals && a.budget == b.budget
        };
        self.kind == other.kind
            && self.installed == other.installed
            && window_eq(&self.five_hour, &other.five_hour)
            && window_eq(&self.today, &other.today)
            && window_eq(&self.week, &other.week)
            && self.daily == other.daily
            && self.projects == other.projects
            && self.models == other.models
            && self.provider_limits == other.provider_limits
            && self.billing == other.billing
            && self.plan_windows == other.plan_windows
            && self.live_source == other.live_source
    }
}
