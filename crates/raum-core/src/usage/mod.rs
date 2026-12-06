//! Harness usage: how many tokens (and, estimated, dollars) each harness
//! consumed, against which plan limits and user budgets.
//!
//! Everything here reads files the harnesses already write on this machine —
//! raum makes no network calls for usage and never asks a provider:
//!
//! | Harness     | Source                                                     | Cost                 |
//! |-------------|------------------------------------------------------------|----------------------|
//! | Claude Code | `~/.claude/projects/**/<session>.jsonl` (+ `subagents/`)   | estimated (prices)   |
//! | Codex       | `~/.codex/sessions/**/rollout-*.jsonl`, `archived_sessions` | estimated (prices)   |
//! | OpenCode    | `~/.local/share/opencode/opencode.db`, legacy `storage/`   | recorded by OpenCode |
//!
//! Plan-limit state, where the harness exposes it: Codex records its
//! `rate_limits` windows (used %, reset time) with every token count; Claude
//! Code hands `rate_limits` to its status-line command (see [`statusline`])
//! and stamps a `quotaLimits` object on a transcript line when a limit
//! rejected a request. [`plan`] turns those readings into "N % of the plan
//! window", measured or clearly estimated; [`billing`] decides whether a
//! harness is paid by plan, API key or credits.
//!
//! Entry points:
//! * [`session_usage`] — totals for one harness session by its own id.
//! * [`UsageScanner`] + [`build_report`] — incremental scan of recent usage
//!   and the per-harness report the UI shows.

pub mod billing;
mod claude;
mod codex;
pub mod config;
pub mod live;
mod opencode;
pub mod plan;
pub mod pricing;
mod report;
mod scan;
mod session;
pub mod statusline;
pub mod time;
mod types;

pub use config::{DEFAULT_WARN_PERCENT, HarnessBudgets, UsageConfig};
pub use live::{
    drain_recorded_claude_readings, latest_model, latest_plan_use, latest_plan_window,
    publish_latest_model, publish_plan_use, record_claude_rate_limit,
};
pub use plan::{Calibration, Calibrations};
pub use pricing::{ModelPrice, PriceTable, normalize_model};
pub use report::{
    ChatRequest, FIVE_HOURS_MS, HISTORY_DAYS, HarnessContext, ReportContext, USAGE_KINDS, WEEK_MS,
    build_chats, build_report, current_limits, evaluate_budget, horizon_ms, summarize,
};
pub use scan::{SessionSummary, SourceMeta, UsageScanner, UsageSources};
pub use session::{session_usage, session_usage_priced};
pub use types::{
    BillingInfo, BillingMode, BudgetLevel, BudgetStatus, ChatUsage, ContextFill, CostKind,
    DayUsage, HarnessUsage, LimitObservation, LiveSourceStatus, ModelUsage, PlanReading,
    PlanWindow, ProjectUsage, ProviderLimit, ReadingSource, Usage, UsageReport, UsageTotals,
    UsageWindow, WindowUsage,
};
