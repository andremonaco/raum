//! What doppel's runs cost and produced, day by day (plan 20 §3.2).
//!
//! The run history keeps 48 hours, so a week of spend cannot be summed from
//! it. Every run is also booked into a per-day tally kept for
//! [`KEEP_DAYS`] in the ledger's JSON body (no migration: an old ledger
//! loads with none). What the runs produced (cards, how they were taken,
//! fixes, merged pull requests) is still on record in the ledger and is
//! counted from it when asked ([`week`]). What came of the work doppel was
//! given is counted from its attempts' receipts ([`results()`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::model::{ActivityKind, Ledger, Response, RunOutcome, RunRecord};

mod results;
pub use results::{
    AttemptRecord, LinkKind, ResultLink, Results, attempt_records, correction, results,
    unnecessary, unobserved_ms,
};

pub const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// Days of run tallies kept: a week, with room for "the week before".
pub const KEEP_DAYS: u64 = 35;
/// The days a week covers: today and the six before.
pub const WEEK_DAYS: u64 = 7;

/// Every run of one day (UTC, `at_ms / DAY_MS`), counted when it is
/// recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunDay {
    /// Looks, background and asked-for.
    pub looks: u32,
    /// Looks that changed nothing.
    pub empty_looks: u32,
    /// Runs of any kind that failed.
    pub failed: u32,
    /// Stronger-agent runs.
    pub investigations: u32,
    /// Cheap model steps inside a duty (an issue, an update, a tidy pass).
    pub duty_steps: u32,
    /// Studies, reflections and focus drafts.
    pub studies: u32,
    pub scouts: u32,
    /// Readings of and answers to what the developer wrote (no looks since
    /// plan 50).
    pub answers: u32,
    /// Cards added.
    pub cards: u32,
    /// Cards closed.
    pub closed: u32,
    /// Cost the harnesses reported, in millionths of a dollar.
    pub cost_micros: u64,
    /// Cost estimated from tokens and list prices where nothing was
    /// reported.
    pub estimated_micros: u64,
    /// Runs with neither.
    pub unpriced: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// Dollars as millionths, never below zero.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn micros(usd: f64) -> u64 {
    (usd.max(0.0) * 1e6).round() as u64
}

impl RunDay {
    /// Count `run`.
    pub fn book(&mut self, run: &RunRecord) {
        let counter = if run.strong {
            &mut self.investigations
        } else if run.duty.is_some() {
            &mut self.duty_steps
        } else if run.study {
            &mut self.studies
        } else if run.scout {
            &mut self.scouts
        } else if run.kind == Some(ActivityKind::Answering) {
            &mut self.answers
        } else {
            if run.outcome == RunOutcome::Nothing {
                self.empty_looks += 1;
            }
            &mut self.looks
        };
        *counter += 1;
        if run.outcome == RunOutcome::Failed {
            self.failed += 1;
        }
        self.cards += run.added;
        self.closed += run.resolved;
        match (run.cost_usd, run.estimated_cost_usd) {
            (Some(cost), _) => self.cost_micros += micros(cost),
            (None, Some(estimate)) => self.estimated_micros += micros(estimate),
            (None, None) => self.unpriced += 1,
        }
        self.input_tokens += run.input_tokens;
        self.output_tokens += run.output_tokens;
    }

    /// Add another day's counts.
    pub fn add(&mut self, other: &RunDay) {
        self.looks += other.looks;
        self.empty_looks += other.empty_looks;
        self.failed += other.failed;
        self.investigations += other.investigations;
        self.duty_steps += other.duty_steps;
        self.studies += other.studies;
        self.scouts += other.scouts;
        self.answers += other.answers;
        self.cards += other.cards;
        self.closed += other.closed;
        self.cost_micros += other.cost_micros;
        self.estimated_micros += other.estimated_micros;
        self.unpriced += other.unpriced;
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
    }
}

/// Book `run` into its day, and drop the days more than [`KEEP_DAYS`]
/// before it.
pub fn book(days: &mut BTreeMap<u64, RunDay>, run: &RunRecord) {
    let day = run.at_ms / DAY_MS;
    days.entry(day).or_default().book(run);
    days.retain(|d, _| d + KEEP_DAYS > day);
}

/// What one project's doppel spent and produced in the seven days up to
/// `now_ms` (today and the six before), or since the first day it has a
/// tally for when that is later.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Week {
    /// Where the counted days begin (midnight UTC).
    pub since_ms: u64,
    /// Days counted: 7, fewer right after the upgrade or when doppel was
    /// switched on lately, 0 when nothing ever ran.
    pub days: u32,
    pub runs: RunDay,
    /// What the sessions doppel started (fixes, investigations from a card)
    /// in those days have cost, in millionths of a dollar.
    pub sessions_cost_micros: u64,
    /// Fixes started in those days.
    pub fixes_started: u32,
    /// Fix pull requests that merged, and pull requests doppel merged
    /// itself.
    pub prs_merged: u32,
    /// What doppel reported whose response changed in those days, by
    /// response.
    pub acted: u32,
    pub turned_down: u32,
    pub wrong: u32,
}

/// [`Week`] of `ledger` at `now_ms`.
#[must_use]
pub fn week(ledger: &Ledger, now_ms: u64) -> Week {
    let today = now_ms / DAY_MS;
    let first = today.saturating_sub(WEEK_DAYS - 1);
    let Some(oldest) = ledger.days.keys().next().copied() else {
        return Week {
            since_ms: first * DAY_MS,
            ..Week::default()
        };
    };
    let from = oldest.clamp(first, today);
    let since = from * DAY_MS;
    let within = |at: u64| at >= since && at <= now_ms;
    let mut out = Week {
        since_ms: since,
        days: u32::try_from(today - from + 1).unwrap_or(u32::MAX),
        ..Week::default()
    };
    for (_, day) in ledger.days.range(from..=today) {
        out.runs.add(day);
    }
    for item in ledger.items.iter().filter(|i| i.dispatched) {
        if within(item.dispatched_at_ms) {
            out.sessions_cost_micros += item.dispatch_cost_micros;
            out.fixes_started += u32::from(item.fix_branch.is_some());
        }
        // A fix's pull request is final once merged; its item was last
        // touched when that was seen.
        let merged = item.pr.as_ref().is_some_and(|pr| pr.state == "merged");
        out.prs_merged += u32::from(merged && within(item.updated_at_ms));
    }
    let merged_here = ledger.merged.iter().filter(|m| within(m.at_ms)).count();
    out.prs_merged += u32::try_from(merged_here).unwrap_or(u32::MAX);
    for reported in ledger.memory.iter().filter(|r| within(r.at_ms)) {
        match reported.response {
            Response::Acted => out.acted += 1,
            Response::Rejected => out.turned_down += 1,
            Response::Wrong => out.wrong += 1,
            Response::None | Response::Redundant => {}
        }
    }
    out
}

#[cfg(test)]
mod tests;
