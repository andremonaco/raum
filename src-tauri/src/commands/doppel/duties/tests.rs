//! The engine's wiring after a heartbeat (plan 40, P4.2): the report as
//! answers, standing failures through beats, and the tells.

use super::*;
use raum_core::doppel::duty::Tell;
use raum_core::doppel::duty::engine::watch_of;
use raum_core::doppel::model::FactState;
use raum_core::doppel::{DutyKind, DutyState, Fact, Rule, Tempo, WATCH_CI, WATCH_DEPLOYMENTS};

const SLUG: &str = "p";
const NOW: u64 = 1_796_000_000_000;
const MINUTE: u64 = 60 * 1000;

fn service() -> (tempfile::TempDir, DoppelService) {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    (dir, svc)
}

fn fact(key: &str) -> Fact {
    Fact {
        key: key.into(),
        watch: watch_of(key).into(),
        summary: format!("workflow `{key}` is failing on `main`"),
        ..Fact::default()
    }
}

fn failing_in_ledger(svc: &DoppelService, key: &str) {
    svc.mutate(SLUG, |ledger, now| {
        ledger.facts.insert(
            key.into(),
            FactState {
                digest: "d".into(),
                first_seen_ms: now,
                since_ms: now,
                summary: format!("workflow `{key}` is failing on `main`"),
            },
        );
        true
    });
}

fn beat(svc: &DoppelService, report: &WatchReport, at: u64) {
    let root = std::env::temp_dir();
    tauri::async_runtime::block_on(follow(
        svc,
        SLUG,
        &root,
        &DoppelConfig::default(),
        report,
        &[],
        at,
    ));
}

fn duties(svc: &DoppelService) -> Vec<raum_core::doppel::Duty> {
    svc.store().duties(SLUG, DutyFilter::All)
}

#[test]
fn answers_from_report() {
    let report = WatchReport {
        collected: vec![WATCH_CI.into(), "issues".into()],
        blind: vec![(WATCH_DEPLOYMENTS.into(), "rate limited".into())],
        facts: vec![
            fact("ci:build"),
            fact("deployments:production"),
            fact("security_alerts:9"),
        ],
        judged: vec![("security_alerts".into(), vec!["security_alerts:9".into()])],
        capped: vec!["security_alerts".into()],
        ..WatchReport::default()
    };
    let answers = answers(&report);
    let get = |w: &str| answers.iter().find(|a| a.watch == w).unwrap();
    assert!(get(WATCH_CI).complete);
    assert_eq!(get(WATCH_CI).failing, vec!["ci:build".to_string()]);
    assert!(get("issues").complete);
    let alerts = get("security_alerts");
    assert!(!alerts.complete);
    assert_eq!(alerts.judged, vec!["security_alerts:9".to_string()]);
    // Blind, but what it did report still fails.
    let deployments = get(WATCH_DEPLOYMENTS);
    assert!(!deployments.complete);
    assert_eq!(
        deployments.failing,
        vec!["deployments:production".to_string()]
    );
}

#[test]
fn a_failure_stays_until_a_complete_answer_leaves_it_out() {
    let (_dir, svc) = service();
    failing_in_ledger(&svc, "ci:build");
    let ci_failing = WatchReport {
        collected: vec![WATCH_CI.into()],
        facts: vec![fact("ci:build")],
        ..WatchReport::default()
    };
    beat(&svc, &ci_failing, NOW);
    let live = svc.store().duties(SLUG, DutyFilter::Live);
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].kind, DutyKind::Condition);

    // Failed looks reset the facts, and ci could not be read.
    svc.mutate(SLUG, |ledger, _| {
        ledger.facts.clear();
        true
    });
    let blind = WatchReport {
        blind: vec![(WATCH_CI.into(), "gh is not signed in".into())],
        ..WatchReport::default()
    };
    beat(&svc, &blind, NOW + MINUTE);
    assert_eq!(duties(&svc)[0].state, DutyState::Open);

    let ci_green = WatchReport {
        collected: vec![WATCH_CI.into()],
        ..WatchReport::default()
    };
    beat(&svc, &ci_green, NOW + 2 * MINUTE);
    let done = &duties(&svc)[0];
    assert_eq!(done.state, DutyState::Done);
    assert_eq!(done.evidence.last().unwrap().at_ms, NOW + 2 * MINUTE);
    // A condition posts nothing.
    assert!(svc.thread(SLUG, 50).is_empty());
}

#[test]
fn quiet_project_polls_watch_with_open_condition() {
    let (_dir, svc) = service();
    failing_in_ledger(&svc, "ci:build");
    beat(&svc, &WatchReport::default(), NOW);
    let live = svc.store().duties(SLUG, DutyFilter::Live);
    assert_eq!(live.len(), 1);
    let quiet = Ledger::default();
    assert_eq!(quiet.tempo(now_ms()), Tempo::Quiet);
    let watch = watch_of(&live[0].subject);
    assert!(!watch_skipped(
        &quiet,
        &DoppelConfig::default(),
        false,
        watch
    ));
}

#[test]
fn switched_off_is_the_developers_mute_only() {
    let cfg = DoppelConfig::default();
    let mut ledger = Ledger::default();
    ledger.rules.push(Rule {
        watch: Some(WATCH_CI.into()),
        learned: true,
        ..Rule::default()
    });
    assert!(
        !switched_off(&ledger, &cfg, WATCH_CI),
        "a learned mute still reads it"
    );
    ledger.rules[0].learned = false;
    assert!(switched_off(&ledger, &cfg, WATCH_CI));
    let muted = DoppelConfig {
        muted: vec![WATCH_DEPLOYMENTS.into()],
        ..DoppelConfig::default()
    };
    assert!(switched_off(&Ledger::default(), &muted, WATCH_DEPLOYMENTS));
    let observe_off = DoppelConfig {
        observe: Autonomy::Off,
        ..DoppelConfig::default()
    };
    assert!(switched_off(
        &Ledger::default(),
        &observe_off,
        WATCH_OPERATIONS
    ));
    assert!(!switched_off(&Ledger::default(), &cfg, WATCH_OPERATIONS));
}

#[test]
fn muted_watch_drops_its_condition_through_the_beat() {
    let (_dir, svc) = service();
    failing_in_ledger(&svc, "ci:build");
    beat(&svc, &WatchReport::default(), NOW);
    let muted = DoppelConfig {
        muted: vec![WATCH_CI.into()],
        ..DoppelConfig::default()
    };
    let root = std::env::temp_dir();
    tauri::async_runtime::block_on(follow(
        &svc,
        SLUG,
        &root,
        &muted,
        &WatchReport::default(),
        &[],
        NOW + MINUTE,
    ));
    assert_eq!(duties(&svc)[0].state, DutyState::Dropped);
}

#[test]
fn post_tell_binds_the_duty() {
    let (_dir, svc) = service();
    svc.post_tell(
        SLUG,
        &Tell {
            duty_id: "d0123456789".into(),
            item_id: Some("i1".into()),
            text: " Check e2e. No CI workflow is known to run e2e. ".into(),
            urgent: true,
        },
    );
    svc.post_tell(
        SLUG,
        &Tell {
            duty_id: "d1".into(),
            item_id: None,
            text: "  ".into(),
            urgent: false,
        },
    );
    let thread = svc.thread(SLUG, 50);
    assert_eq!(thread.len(), 1, "an empty tell posts nothing");
    let message = &thread[0];
    assert_eq!(message.role, ThreadRole::Doppel);
    assert_eq!(
        message.text,
        "Check e2e. No CI workflow is known to run e2e."
    );
    assert_eq!(message.duty_id.as_deref(), Some("d0123456789"));
    assert_eq!(message.item_id.as_deref(), Some("i1"));
    assert!(message.urgent);
}
