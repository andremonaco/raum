//! The day's spends one by one, which the dollar budget adds up.

use super::*;
use raum_core::doppel::DoppelItem;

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
