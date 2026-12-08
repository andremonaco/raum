use super::*;
use crate::doppel::model::{DoppelItem, FixPr, MergedPr, Reported};

const NOW: u64 = 100 * DAY_MS + 15 * 60 * 60 * 1000;

fn run(at_ms: u64) -> RunRecord {
    RunRecord {
        at_ms,
        ..RunRecord::default()
    }
}

#[test]
fn a_run_is_booked_into_its_day() {
    let mut days = BTreeMap::new();
    let today = NOW / DAY_MS;
    // A look that changed something, priced by the harness.
    book(
        &mut days,
        &RunRecord {
            outcome: RunOutcome::Changed,
            added: 2,
            resolved: 1,
            cost_usd: Some(0.012_345),
            input_tokens: 9_000,
            output_tokens: 300,
            ..run(NOW)
        },
    );
    // An empty look, estimated.
    book(
        &mut days,
        &RunRecord {
            estimated_cost_usd: Some(0.002),
            ..run(NOW)
        },
    );
    // A failed investigation, neither priced nor estimated.
    book(
        &mut days,
        &RunRecord {
            strong: true,
            outcome: RunOutcome::Failed,
            ..run(NOW)
        },
    );
    // A study, a scout, an answer to the developer and a step inside a
    // duty: no looks.
    for r in [
        RunRecord {
            study: true,
            ..run(NOW)
        },
        RunRecord {
            scout: true,
            ..run(NOW)
        },
        RunRecord {
            kind: Some(ActivityKind::Answering),
            manual: true,
            ..run(NOW)
        },
        RunRecord {
            kind: Some(ActivityKind::Duty),
            duty: Some("d1".into()),
            ..run(NOW)
        },
    ] {
        book(&mut days, &r);
    }
    // Reported cost wins over an estimate.
    book(
        &mut days,
        &RunRecord {
            study: true,
            cost_usd: Some(0.001),
            estimated_cost_usd: Some(5.0),
            ..run(NOW)
        },
    );
    // Yesterday's run goes into yesterday.
    book(&mut days, &run(NOW - DAY_MS));

    assert_eq!(days.len(), 2);
    assert_eq!(
        days[&today],
        RunDay {
            looks: 2,
            empty_looks: 1,
            failed: 1,
            investigations: 1,
            duty_steps: 1,
            studies: 2,
            scouts: 1,
            answers: 1,
            cards: 2,
            closed: 1,
            cost_micros: 12_345 + 1_000,
            estimated_micros: 2_000,
            unpriced: 5,
            input_tokens: 9_000,
            output_tokens: 300,
        }
    );
    assert_eq!(days[&(today - 1)].looks, 1);
}

#[test]
fn days_older_than_keep_are_dropped() {
    let mut days = BTreeMap::new();
    let today = NOW / DAY_MS;
    book(&mut days, &run(NOW - KEEP_DAYS * DAY_MS));
    book(&mut days, &run(NOW - (KEEP_DAYS - 1) * DAY_MS));
    assert_eq!(days.len(), 2, "nothing newer booked yet");
    book(&mut days, &run(NOW));
    assert_eq!(
        days.keys().copied().collect::<Vec<_>>(),
        [today - (KEEP_DAYS - 1), today]
    );
}

fn reported(id: &str, response: Response, at_ms: u64) -> Reported {
    Reported {
        id: id.into(),
        response,
        at_ms,
        ..Reported::default()
    }
}

#[test]
fn week_counts_runs_responses_fixes_and_merges() {
    let first = (NOW / DAY_MS - 6) * DAY_MS;
    let mut ledger = Ledger::default();
    // Tallied 10 days back: a full week is known.
    for at in [NOW - 10 * DAY_MS, first - 1, first, NOW] {
        book(
            &mut ledger.days,
            &RunRecord {
                cost_usd: Some(0.5),
                ..run(at)
            },
        );
    }
    ledger.memory = vec![
        reported("a", Response::Acted, first),
        reported("b", Response::Acted, NOW),
        reported("c", Response::Rejected, NOW - DAY_MS),
        reported("d", Response::Wrong, NOW),
        reported("e", Response::Redundant, NOW),
        reported("f", Response::None, NOW),
        // Its response changed before the week: not counted.
        reported("g", Response::Acted, first - 1),
    ];
    let fix = |id: &str, dispatched_at_ms: u64, branch: bool, merged_at: Option<u64>| DoppelItem {
        id: id.into(),
        dispatched: true,
        dispatched_at_ms,
        dispatch_cost_micros: 250_000,
        fix_branch: branch.then(|| format!("doppel/{id}")),
        pr: merged_at.map(|_| FixPr {
            number: 7,
            state: "merged".into(),
            ..FixPr::default()
        }),
        updated_at_ms: merged_at.unwrap_or(dispatched_at_ms),
        ..DoppelItem::default()
    };
    ledger.items = vec![
        fix("f1", NOW - DAY_MS, true, Some(NOW)),
        // An investigation started from a card: cost, but no fix.
        fix("f2", NOW, false, None),
        // Started and merged before the week.
        fix("f3", first - DAY_MS, true, Some(first - 1)),
        // Started before the week, merged in it.
        fix("f4", first - DAY_MS, true, Some(first + 1)),
    ];
    ledger.merged = vec![
        MergedPr {
            number: 9,
            at_ms: NOW,
            ..MergedPr::default()
        },
        MergedPr {
            number: 8,
            at_ms: first - 1,
            ..MergedPr::default()
        },
    ];
    let week = week(&ledger, NOW);
    assert_eq!(week.since_ms, first);
    assert_eq!(week.days, 7);
    assert_eq!(week.runs.looks, 2, "{week:?}");
    assert_eq!(week.runs.cost_micros, 1_000_000);
    assert_eq!(week.sessions_cost_micros, 500_000);
    assert_eq!(week.fixes_started, 1);
    assert_eq!(week.prs_merged, 3);
    assert_eq!((week.acted, week.turned_down, week.wrong), (2, 1, 1));
}

#[test]
fn week_says_how_many_days_it_knows() {
    let today = NOW / DAY_MS;
    // Nothing ever ran: no days, the window's start.
    let empty = week(&Ledger::default(), NOW);
    assert_eq!((empty.days, empty.since_ms), (0, (today - 6) * DAY_MS));
    assert_eq!(empty.runs, RunDay::default());
    // Tallied since yesterday: two days, from yesterday's midnight.
    let mut ledger = Ledger::default();
    book(&mut ledger.days, &run(NOW - DAY_MS));
    let two = week(&ledger, NOW);
    assert_eq!((two.days, two.since_ms), (2, (today - 1) * DAY_MS));
    assert_eq!(two.runs.looks, 1);
    // A quiet day in between does not shorten what is known.
    book(&mut ledger.days, &run(NOW - 20 * DAY_MS));
    assert_eq!(week(&ledger, NOW).days, 7);
}
