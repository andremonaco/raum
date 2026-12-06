//! The situation wired into the service (plan 30, P3.6): what a look the
//! picker started records, what a look was shown, what a guess may start,
//! and the scouts the situation turns back on.

use raum_core::doppel::model::FactState;
use raum_core::doppel::select::{SelectInput, rank_work, signals_from_ledger};
use raum_core::doppel::situation::{
    Action, ObservedDeployment, ObservedRelease, OutsideAuthors, QuestionAbout,
};
use raum_core::doppel::{DoppelOp, Focus, FocusSource, HeadlessOutput, Rung, Situation, WorkKind};

use super::*;
use crate::commands::doppel::situation::InventoryReport;

const NOW: u64 = 1_796_385_600_000; // 4 Dec 2026, 12:00 UTC

fn picked(guess: bool) -> Selection {
    Selection {
        rung: Rung::Demand,
        kind: WorkKind::Respond,
        action: Action::Look,
        subject: "pull_requests:review:41#d41".into(),
        reason: "pull request #41, opened on 2 Dec, waits for your review".into(),
        because: "pull request #41, opened on 2 Dec, waits for the developer's review".into(),
        evidence_at_ms: NOW - 2 * DAY_MS,
        guess,
    }
}

fn applying(selection: Option<Selection>, shown: Vec<String>) -> Applying {
    Applying {
        max_open: 10,
        observe_auto: false,
        outside_input: false,
        live_sessions: Vec::new(),
        cursor: 0,
        outside_from: 0,
        skipped_facts: Vec::new(),
        stages: BTreeMap::new(),
        elective: selection.is_some(),
        selection,
        shown,
        verify: super::verify::Verifying::default(),
    }
}

fn answer(ops: Vec<DoppelOp>) -> Result<HeadlessOutput, String> {
    Ok(HeadlessOutput {
        ops: DoppelOps {
            ops,
            ..DoppelOps::default()
        },
        usage: RunUsage::default(),
    })
}

fn add(title: &str) -> DoppelOp {
    DoppelOp {
        op: "add".into(),
        title: Some(title.into()),
        why: Some("It waits for a review.".into()),
        evidence: Some(vec!["README.md:1".into()]),
        ..DoppelOp::default()
    }
}

fn review_fact(ledger: &mut Ledger) {
    ledger.facts.insert(
        "pull_requests:review:41".into(),
        FactState {
            digest: "d41".into(),
            first_seen_ms: NOW - DAY_MS,
            since_ms: NOW - 2 * DAY_MS,
            summary: "Review requested: #41".into(),
        },
    );
}

fn ranked(ledger: &Ledger, now: u64) -> Vec<Selection> {
    let signals = signals_from_ledger(ledger, |_| false, |_| false);
    rank_work(&SelectInput {
        now_ms: now,
        utc_offset_minutes: 0,
        duties: &[],
        live_duty_subjects: &[],
        situation: &ledger.situation,
        signals: &signals,
        owner_focus_gap_ms: DAY_MS,
    })
}

#[test]
fn elective_run_records_selection_and_pick() {
    let mut ledger = Ledger::default();
    let selection = picked(false);
    let (_, report) = applying(Some(selection.clone()), Vec::new()).apply(
        &mut ledger,
        NOW,
        "p",
        &answer(Vec::new()),
        RunRecord {
            at_ms: NOW,
            ..RunRecord::default()
        },
    );
    assert!(report.is_some(), "the look succeeded");
    let run = ledger.runs.last().unwrap();
    assert_eq!(run.selection.as_ref(), Some(&selection));
    assert!(run.elective);
    assert_eq!(ledger.situation.picked.get(&selection.subject), Some(&NOW));
    assert_eq!(ledger.situation.last_elective_ms, NOW);
    // Stored with the run and read back as it was.
    let json = serde_json::to_value(run).unwrap();
    assert_eq!(json["elective"], true);
    assert_eq!(json["selection"]["rung"], "demand");
    let back: RunRecord = serde_json::from_value(json).unwrap();
    assert_eq!(back.selection, Some(selection.clone()));

    // A failed picked look still had its turn: not picked again at once.
    let mut failed = Ledger::default();
    applying(Some(selection.clone()), Vec::new()).apply(
        &mut failed,
        NOW,
        "p",
        &Err("timed out".into()),
        RunRecord::default(),
    );
    assert_eq!(failed.situation.picked.get(&selection.subject), Some(&NOW));
    assert!(failed.runs.last().unwrap().elective);

    // Any other run has neither, and serialises without them.
    let mut other = Ledger::default();
    applying(None, Vec::new()).apply(
        &mut other,
        NOW,
        "p",
        &answer(Vec::new()),
        RunRecord::default(),
    );
    let run = other.runs.last().unwrap();
    assert!(run.selection.is_none() && !run.elective);
    assert_eq!(other.situation.last_elective_ms, 0);
    let json = serde_json::to_value(run).unwrap();
    assert!(json.get("selection").is_none() && json.get("elective").is_none());
}

#[test]
fn shown_facts_are_not_reelected_for_seven_days() {
    let mut ledger = Ledger::default();
    review_fact(&mut ledger);
    assert_eq!(ranked(&ledger, NOW).len(), 1, "the review waits");
    // A look was shown the fact and judged it.
    let shown = shown_subjects(
        &ledger,
        ["pull_requests:review:41", "routine:x:1"].into_iter(),
    );
    assert_eq!(shown, ["pull_requests:review:41#d41"]);
    applying(None, shown).apply(
        &mut ledger,
        NOW,
        "p",
        &answer(Vec::new()),
        RunRecord::default(),
    );
    assert!(ranked(&ledger, NOW + DAY_MS).is_empty());
    assert!(ranked(&ledger, NOW + 6 * DAY_MS).is_empty());
    assert_eq!(ranked(&ledger, NOW + 7 * DAY_MS).len(), 1);
    // Changed since, it is new demand at once.
    ledger
        .facts
        .get_mut("pull_requests:review:41")
        .unwrap()
        .digest = "d42".into();
    assert_eq!(ranked(&ledger, NOW + DAY_MS).len(), 1);

    // A failed look judged nothing.
    let mut failed = Ledger::default();
    review_fact(&mut failed);
    let shown = shown_subjects(&failed, ["pull_requests:review:41"].into_iter());
    applying(None, shown).apply(
        &mut failed,
        NOW,
        "p",
        &Err("timed out".into()),
        RunRecord::default(),
    );
    assert_eq!(ranked(&failed, NOW + DAY_MS).len(), 1);
}

#[test]
fn guess_run_never_auto_researches() {
    // Allowed on its own, from a look on nothing outside, after the
    // project's overview: it runs.
    assert!(runs_on_its_own(Autonomy::Auto, false, false, true));
    // Started for a guess: never on its own; it recommends instead.
    assert!(!runs_on_its_own(Autonomy::Auto, false, true, true));
    let (outside_input, guess) = (false, true);
    assert!(recommends(Autonomy::Auto, outside_input || guess));
    // Outside text holds it back the same way.
    assert!(!runs_on_its_own(Autonomy::Auto, true, false, true));
    // Before the overview (not understood yet) the same: it recommends.
    assert!(!runs_on_its_own(Autonomy::Auto, false, false, false));
    let understood = false;
    assert!(recommends(Autonomy::Auto, outside_input || !understood));
    // On ask (the default) nothing runs either way.
    for guess in [false, true] {
        for understood in [false, true] {
            assert!(!runs_on_its_own(Autonomy::Ask, false, guess, understood));
            assert!(!runs_on_its_own(Autonomy::Off, false, guess, understood));
        }
    }
    assert!(!recommends(Autonomy::Off, true));
    assert!(!raum_core::doppel::select::may_start_on_its_own(Some(
        &picked(true)
    )));
}

#[test]
fn items_from_selected_run_carry_because() {
    let mut ledger = Ledger::default();
    let selection = picked(false);
    let (outcome, _) = applying(Some(selection.clone()), Vec::new()).apply(
        &mut ledger,
        NOW,
        "p",
        &answer(vec![add("Review pull request #41")]),
        RunRecord::default(),
    );
    assert_eq!(outcome.added.len(), 1);
    let item = &ledger.items[0];
    assert_eq!(item.because.as_deref(), Some(selection.reason.as_str()));
    // A card any other look added has no "why this".
    let mut other = Ledger::default();
    applying(None, Vec::new()).apply(
        &mut other,
        NOW,
        "p",
        &answer(vec![add("Review pull request #41")]),
        RunRecord::default(),
    );
    assert_eq!(other.items[0].because, None);
    let json = serde_json::to_value(&other.items[0]).unwrap();
    assert!(json.get("because").is_none());
}

fn report(releases: Vec<ObservedRelease>, deployments: Vec<ObservedDeployment>) -> InventoryReport {
    InventoryReport {
        at_ms: NOW,
        releases: Ok(releases),
        deployments: Ok(deployments),
        authors: Ok(OutsideAuthors::default()),
        commits: Ok(Vec::new()),
        newest_session_ms: Ok(0),
    }
}

#[test]
fn scouts_run_again_once_the_situation_has_something() {
    let cfg = DoppelConfig::default();
    assert!(cfg.daily_scout_cap > 0);
    // Nothing observed and no focus: no dependency research.
    let mut ledger = Ledger::default();
    assert_eq!(scout_batch(&ledger, &cfg, NOW), 0);
    report(Vec::new(), Vec::new()).apply(&mut ledger.situation);
    assert_eq!(
        scout_batch(&ledger, &cfg, NOW),
        0,
        "an empty read is no commitment"
    );

    // The inventory sees a deployment: one package per heartbeat.
    let mut deployed = Ledger::default();
    report(
        Vec::new(),
        vec![ObservedDeployment {
            environment: "production".into(),
            state: "success".into(),
            at_ms: NOW - DAY_MS,
        }],
    )
    .apply(&mut deployed.situation);
    assert_eq!(scout_batch(&deployed, &cfg, NOW), 1);

    // A focus drafted from what the developer typed: one as well.
    let mut focused = Ledger::default();
    focused.situation.focus = Some(Focus {
        id: "abc123".into(),
        text: "Get the importer working".into(),
        kind: WorkKind::Evolve,
        set_by: FocusSource::Drafted,
        at_ms: NOW,
        expires_ms: NOW + 7 * DAY_MS,
        ..Focus::default()
    });
    assert_eq!(scout_batch(&focused, &cfg, NOW), 1);

    // People rely on the releases: two.
    let mut released = Ledger::default();
    report(
        vec![ObservedRelease {
            tag: "v2.1.0".into(),
            published_ms: NOW - 6 * DAY_MS,
            draft: false,
            prerelease: false,
        }],
        Vec::new(),
    )
    .apply(&mut released.situation);
    assert_eq!(
        scout_batch(&released, &cfg, NOW),
        0,
        "not until the owner says so"
    );
    let said = released.situation.set_support(
        "release",
        true,
        raum_core::doppel::Origin::DeveloperClick,
        NOW,
    );
    assert!(said.is_some());
    assert_eq!(scout_batch(&released, &cfg, NOW), 2);

    // No scout budget, or the dependencies watch muted: none.
    let no_cap = DoppelConfig {
        daily_scout_cap: 0,
        ..DoppelConfig::default()
    };
    assert_eq!(scout_batch(&released, &no_cap, NOW), 0);
    let muted = DoppelConfig {
        muted: vec![WATCH_DEPENDENCIES.to_string()],
        ..DoppelConfig::default()
    };
    assert_eq!(scout_batch(&released, &muted, NOW), 0);
}

#[test]
fn the_heartbeat_asks_one_question_and_closes_it_after_a_week() {
    let mut situation = Situation::default();
    assert!(
        !settle_question(&mut situation, false, true, NOW, 0),
        "nothing to ask"
    );
    report(
        vec![ObservedRelease {
            tag: "v2.1.0".into(),
            published_ms: NOW - 6 * DAY_MS,
            draft: false,
            prerelease: false,
        }],
        Vec::new(),
    )
    .apply(&mut situation);
    assert!(settle_question(&mut situation, false, true, NOW, 0));
    let question = situation.question.clone().unwrap();
    assert_eq!(question.about, QuestionAbout::Release);
    assert!(question.text.starts_with("v2.1.0 was published on 28 Nov."));
    // Asked: nothing more this week.
    assert!(!settle_question(
        &mut situation,
        true,
        true,
        NOW + DAY_MS,
        0
    ));
    assert_eq!(situation.question.as_ref(), Some(&question));
    // Unanswered for a week: closed, and the next one may be asked.
    assert!(settle_question(
        &mut situation,
        true,
        true,
        NOW + 7 * DAY_MS,
        0
    ));
    assert_ne!(situation.question.as_ref(), Some(&question));
    assert_eq!(
        situation.question.as_ref().map(|q| &q.about),
        Some(&QuestionAbout::FilesSayDeployed)
    );
}

fn released(published_ms: u64) -> Ledger {
    let mut ledger = Ledger::default();
    report(
        vec![ObservedRelease {
            tag: "v2.1.0".into(),
            published_ms,
            draft: false,
            prerelease: false,
        }],
        Vec::new(),
    )
    .apply(&mut ledger.situation);
    ledger
}

#[test]
fn nothing_elective_starts_before_the_overview() {
    let cfg = DoppelConfig::default();
    // The owner relies on the releases: scouts would run, and a question
    // about the release is waiting to be asked.
    let mut ledger = released(NOW - DAY_MS);
    let mut supported = ledger.clone();
    supported.situation.set_support(
        "release",
        true,
        raum_core::doppel::Origin::DeveloperClick,
        NOW,
    );
    assert_eq!(scout_batch(&supported, &cfg, NOW), 2);
    let none = Elective {
        scouts: 0,
        ideas: false,
        focus_draft: false,
        situation_question: false,
    };
    assert_eq!(elective(&supported, &cfg, NOW), none);
    assert_eq!(elective(&ledger, &cfg, NOW), none);
    // Not asked: no question is put.
    let ask = elective(&ledger, &cfg, NOW).situation_question;
    assert!(!settle_question(&mut ledger.situation, false, ask, NOW, 0));
    assert_eq!(ledger.situation.question, None);

    // Two days after the overview all of it may start.
    supported.understanding.overview.shown_ms = NOW - 2 * DAY_MS;
    assert_eq!(
        elective(&supported, &cfg, NOW),
        Elective {
            scouts: 2,
            ideas: true,
            focus_draft: true,
            situation_question: true,
        }
    );
}

#[test]
fn the_situation_question_waits_a_day_after_the_overview() {
    let cfg = DoppelConfig::default();
    let mut ledger = released(NOW - DAY_MS);
    ledger.understanding.overview.shown_ms = NOW;
    for (at, asks) in [
        (NOW, false),
        (NOW + DAY_MS - 1, false),
        (NOW + DAY_MS, true),
    ] {
        let mut situation = ledger.situation.clone();
        let ask = elective(&ledger, &cfg, at).situation_question;
        assert_eq!(ask, asks, "at {at}");
        assert_eq!(settle_question(&mut situation, false, ask, at, 0), asks);
        assert_eq!(
            situation.question.map(|q| q.about),
            asks.then_some(QuestionAbout::Release)
        );
    }
}
