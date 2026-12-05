//! The day's spends one by one, so the duty engine can say when a spent
//! budget has room again (plan 40, P4.2).

use super::*;
use raum_core::doppel::DoppelItem;
use raum_core::doppel::duty::budget_frees_at;

fn run(at_ms: u64, cost_usd: Option<f64>) -> RunRecord {
    RunRecord {
        at_ms,
        cost_usd,
        ..RunRecord::default()
    }
}

fn session(dispatch_at_ms: u64, dispatch_cost_micros: u64) -> DoppelItem {
    DoppelItem {
        dispatched: true,
        dispatch_at_ms,
        dispatch_cost_micros,
        ..DoppelItem::default()
    }
}

#[test]
fn spends_since_lists_each_priced_spend_inside_the_window() {
    let ledger = Ledger {
        runs: vec![run(10, Some(5.0)), run(200, Some(0.25)), run(300, None)],
        items: vec![session(50, 9_000_000), session(250, 300_000)],
        ..Ledger::default()
    };
    let mut spends = spends_since(&ledger, 100);
    spends.sort_unstable();
    assert_eq!(spends, vec![(200, 250_000), (250, 300_000)]);
    assert_eq!(spent_since(&ledger, 100), 550_000);
    // A refund reported as a negative cost counts as nothing.
    let refund = Ledger {
        runs: vec![run(200, Some(-1.0))],
        ..Ledger::default()
    };
    assert_eq!(spends_since(&refund, 0), vec![(200, 0)]);
}

#[test]
fn a_spent_budget_frees_when_its_oldest_spends_age_out() {
    let now = 2 * DAY_MS;
    let ledger = Ledger {
        runs: vec![
            run(now - 20 * 60 * 60 * 1000, Some(0.60)),
            run(now - 60_000, Some(0.50)),
        ],
        ..Ledger::default()
    };
    let spends = spends_since(&ledger, now - DAY_MS);
    // One dollar a day: spent; free once the first run is a day old.
    assert_eq!(
        budget_frees_at(&spends, 1_000_000, now),
        Some(now - 20 * 60 * 60 * 1000 + DAY_MS)
    );
    assert_eq!(budget_frees_at(&spends, 2_000_000, now), None);
}

#[test]
fn spent_since_counts_estimates_when_nothing_was_reported() {
    let estimated = |at_ms, usd| RunRecord {
        estimated_cost_usd: Some(usd),
        ..run(at_ms, None)
    };
    let ledger = Ledger {
        runs: vec![
            // Codex: no cost reported, an estimate from its tokens.
            estimated(200, 0.5),
            // Reported cost wins over an estimate.
            RunRecord {
                estimated_cost_usd: Some(9.0),
                ..run(210, Some(0.25))
            },
            // Neither: counts nothing.
            run(220, None),
            // Before the window.
            estimated(50, 4.0),
        ],
        ..Ledger::default()
    };
    assert_eq!(spent_since(&ledger, 100), 750_000);
    assert_eq!(spends_since(&ledger, 100).len(), 2);
}
