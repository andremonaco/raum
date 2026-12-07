//! How the operate stage of the project model is observed (plan 60 §3.9):
//! parts to targets or reasons, the sight, the check question's items, and
//! the explain prompt's lines. `PartRef` fixtures of plan 25's shape.

use std::collections::BTreeMap;

use super::*;
use crate::doppel::duty::work::{Material, StepJob};
use crate::doppel::knowledge::{FAILING_AFTER, TargetOrigin};
use crate::doppel::model::{DoppelOp, DoppelOps, Ledger};
use crate::doppel::origin::Origin;
use crate::doppel::understanding::checks::{
    CheckAnswer, CheckKind, answer_checks, open_check_question, wanted_checks,
};
use crate::doppel::understanding::testkit::{NOW, file, part, shop};
use crate::doppel::understanding::{Cite, EntryDraft, Part, parse_slot};
use crate::doppel::{LedgerLimits, LogTargetRoute};

fn part_ref<'a>(
    stage: LifeStage,
    provider: &'a str,
    name: &'a str,
    scope: &[(&'a str, &'a str)],
) -> PartRef<'a> {
    PartRef {
        id: "u000001",
        stage,
        provider,
        name,
        scope: scope.iter().copied().collect(),
        verified: true,
        origin: Origin::ModelFromProject,
        deployed: Some(true),
    }
}

fn scope(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn target_of(way: Option<OperateWay>) -> (LogProvider, BTreeMap<String, String>, String) {
    match way {
        Some(OperateWay::Target(p)) => (p.provider, p.scope, p.label),
        other => panic!("a target, not {other:?}"),
    }
}

fn gap_of(way: Option<OperateWay>) -> String {
    match way {
        Some(OperateWay::NotWatched(gap)) => gap.sentence(),
        other => panic!("a gap, not {other:?}"),
    }
}

#[test]
fn operate_parts_map_to_a_target_or_a_gap_with_a_reason() {
    use LifeStage::{Build, Deploy, Observe};
    // Where it runs.
    assert_eq!(
        target_of(observe(&part_ref(Deploy, "fly", "shop-web", &[]))),
        (
            LogProvider::Fly,
            scope(&[("app", "shop-web")]),
            "fly app shop-web".to_string()
        )
    );
    assert_eq!(
        target_of(observe(&part_ref(
            Deploy,
            "kubernetes",
            "web",
            &[("namespace", "app")]
        ))),
        (
            LogProvider::Kubernetes,
            scope(&[("namespace", "app"), ("workload", "deployment/web")]),
            "deployment/web in namespace app".to_string()
        )
    );
    assert_eq!(
        gap_of(observe(&part_ref(Deploy, "kubernetes", "web", &[]))),
        "I need its namespace, and the files do not say it"
    );
    // How it is watched.
    assert_eq!(
        target_of(observe(&part_ref(
            Observe,
            "app_insights",
            "web-ai",
            &[("resource_group", "rg-prod")]
        ))),
        (
            LogProvider::AppInsights,
            scope(&[("app", "web-ai"), ("resource_group", "rg-prod")]),
            "Application Insights `web-ai`".to_string()
        )
    );
    assert_eq!(
        target_of(observe(&part_ref(
            Observe,
            "app_insights",
            "web-ai",
            &[("resource_group", "rg-prod"), ("role", "api")]
        )))
        .1,
        scope(&[
            ("app", "web-ai"),
            ("resource_group", "rg-prod"),
            ("role", "api")
        ])
    );
    assert_eq!(
        gap_of(observe(&part_ref(Observe, "app_insights", "web-ai", &[]))),
        "I need its resource group, and the files do not say it"
    );
    assert_eq!(
        target_of(observe(&part_ref(
            Observe,
            "log_analytics",
            "logs-prod",
            &[("resource_group", "rg-prod")]
        ))),
        (
            LogProvider::LogAnalytics,
            scope(&[("name", "logs-prod"), ("resource_group", "rg-prod")]),
            "Log Analytics workspace `logs-prod`".to_string()
        )
    );
    assert_eq!(
        gap_of(observe(&part_ref(
            Observe,
            "log_analytics",
            "logs-prod",
            &[]
        ))),
        "I need its resource group, and the files do not say it"
    );
    for (key, label) in [
        ("sentry", "Sentry"),
        ("datadog", "Datadog"),
        ("new_relic", "New Relic"),
        ("grafana", "Grafana"),
        ("prometheus", "Prometheus"),
        ("cloudwatch", "CloudWatch"),
        ("otel_collector", "an OpenTelemetry collector"),
        ("uptime", "an uptime monitor"),
    ] {
        assert_eq!(
            gap_of(observe(&part_ref(Observe, key, "web", &[]))),
            format!("reading errors from {label} is not supported yet")
        );
    }
    // Other places it runs: their status check covers them.
    for key in ["azure_web_app", "vercel", "cloud_run", "url"] {
        assert_eq!(observe(&part_ref(Deploy, key, "web", &[])), None, "{key}");
    }
    // Outside the operate stage, nothing.
    assert_eq!(observe(&part_ref(Build, "fly", "shop-web", &[])), None);
    // A name raum would not put into a command is not read.
    assert_eq!(
        gap_of(observe(&part_ref(Deploy, "fly", "shop web; rm", &[]))),
        "I need its name, and the files do not say it"
    );
}

#[test]
fn an_unverified_part_never_becomes_a_target() {
    let mut said = part_ref(
        LifeStage::Observe,
        "app_insights",
        "web-ai",
        &[("resource_group", "rg-prod")],
    );
    said.verified = false;
    assert_eq!(
        gap_of(observe(&said)),
        "it is only named in text anyone can write"
    );
    // Seen only in a past chat: no item in the question, no target.
    let mut l = shop();
    let mut entry_scope = BTreeMap::new();
    entry_scope.insert(
        "resource_group".to_string(),
        crate::doppel::understanding::ScopeValue {
            value: "rg-prod".into(),
            from: crate::doppel::understanding::ScopeFrom::File {
                path: "infra/main.bicep".into(),
                line: 2,
            },
        },
    );
    let added = l.understanding.add(
        EntryDraft {
            slot: parse_slot("observe.monitoring").unwrap(),
            text: "Application Insights web-ai".into(),
            absent: false,
            cites: vec![Cite::Chat {
                harness: "Claude Code".into(),
                at_ms: NOW,
            }],
            part: Some(Part {
                provider: "app_insights".into(),
                name: "web-ai".into(),
                scope: entry_scope,
                deployed: None,
            }),
        },
        Origin::ModelFromProject,
        NOW,
    );
    assert!(added.is_ok(), "{added:?}");
    assert!(
        wanted_checks(&l)
            .iter()
            .all(|i| !i.label.contains("web-ai")),
    );
    open_check_question(&mut l, false, NOW);
    assert!(
        l.knowledge
            .log_targets
            .iter()
            .all(|t| t.provider != LogProvider::AppInsights)
    );
}

/// The shop, watched by Application Insights `web-ai` (resource group from
/// the Bicep file).
fn watched() -> (Ledger, String) {
    let mut l = shop();
    let id = part(
        &mut l,
        "observe.monitoring",
        "app_insights",
        "web-ai",
        &[("resource_group", "rg-prod")],
        file("infra/main.bicep", 12, "name: 'web-ai'"),
    );
    (l, id)
}

#[test]
fn a_target_for_a_part_is_proposed_never_allowed() {
    let (mut l, id) = watched();
    // observe = ask or auto: only off keeps the question shut, and neither
    // allows anything.
    let q = open_check_question(&mut l, false, NOW).expect("a question");
    let item = q
        .items
        .iter()
        .find(|i| i.part == id)
        .expect("an item for web-ai");
    assert_eq!(item.kind, CheckKind::Errors);
    assert_eq!(
        item.label,
        "count errors and failed requests in Application Insights `web-ai` every 30 minutes"
    );
    let t = l
        .knowledge
        .log_targets
        .iter()
        .find(|t| t.id == item.key)
        .unwrap();
    assert_eq!(
        (t.status, t.origin, t.part.as_deref(), t.set.as_deref()),
        (
            ProbeStatus::Proposed,
            TargetOrigin::Understanding,
            Some(id.as_str()),
            Some(q.id.as_str())
        )
    );
    assert_eq!(t.allowed_by, None);
    // Asked once: the next question does not ask again.
    let again = wanted_checks(&l);
    assert!(again.iter().all(|i| i.part != id), "{again:?}");
    // The click allows it.
    let out = answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW + 2).unwrap();
    assert!(out.allowed >= 1);
    let t = l
        .knowledge
        .log_targets
        .iter()
        .find(|t| t.part.as_deref() == Some(id.as_str()))
        .unwrap();
    assert_eq!(
        (t.status, t.allowed_by),
        (ProbeStatus::Allowed, Some(Origin::DeveloperClick))
    );
    // With observing off no question opens and nothing is proposed.
    let (mut off, _) = watched();
    assert!(open_check_question(&mut off, true, NOW).is_none());
    assert!(off.knowledge.log_targets.is_empty());
}

#[test]
fn allow_target_checks_the_command_again_and_records_the_click() {
    let mut k = Knowledge::default();
    let proposal = |provider, pairs: &[(&str, &str)]| TargetProposal {
        provider,
        scope: scope(pairs),
        label: String::new(),
    };
    let good = k
        .propose_target_for_part(
            "u1",
            proposal(
                LogProvider::AppInsights,
                &[("app", "web-ai"), ("resource_group", "rg")],
            ),
            NOW,
        )
        .unwrap();
    let named = k
        .propose_target_for_part(
            "u2",
            proposal(
                LogProvider::LogAnalytics,
                &[("name", "logs-prod"), ("resource_group", "rg")],
            ),
            NOW,
        )
        .unwrap();
    // The same part twice is one target.
    assert!(
        k.propose_target_for_part("u1", proposal(LogProvider::Fly, &[("app", "other")]), NOW)
            .is_err()
    );
    assert!(
        k.log_targets
            .iter()
            .all(|t| t.status == ProbeStatus::Proposed && t.allowed_by.is_none())
    );
    k.allow_target(&good, NOW).unwrap();
    // A Log Analytics target without its id: the lookup is what is checked.
    k.allow_target(&named, NOW).unwrap();
    for id in [&good, &named] {
        let t = k.log_targets.iter().find(|t| &t.id == id).unwrap();
        assert_eq!(
            (t.status, t.allowed_by),
            (ProbeStatus::Allowed, Some(Origin::DeveloperClick))
        );
    }
    // A target whose command no longer builds is denied, not allowed.
    let bad = k
        .propose_target_for_part(
            "u3",
            proposal(LogProvider::Fly, &[("app", "shop-web")]),
            NOW,
        )
        .unwrap();
    let t = k.log_targets.iter_mut().find(|t| t.id == bad).unwrap();
    t.scope
        .insert("app".into(), "shop web --access-token x".into());
    assert!(k.allow_target(&bad, NOW).is_err());
    let t = k.log_targets.iter().find(|t| t.id == bad).unwrap();
    assert_eq!((t.status, t.allowed_by), (ProbeStatus::Denied, None));
}

#[test]
fn at_most_three_targets_even_from_the_model() {
    let mut l = shop();
    for (n, name) in ["web-1", "web-2", "web-3", "web-4"].iter().enumerate() {
        part(
            &mut l,
            "observe.monitoring",
            "app_insights",
            name,
            &[("resource_group", "rg")],
            file("infra/main.bicep", 10 + u32::try_from(n).unwrap(), name),
        );
    }
    let q = open_check_question(&mut l, false, NOW).expect("a question");
    let errors = q
        .items
        .iter()
        .filter(|i| i.kind == CheckKind::Errors)
        .count();
    assert_eq!(errors, MAX_LOG_TARGETS);
    assert_eq!(l.knowledge.live_targets().count(), MAX_LOG_TARGETS);
    // A chat turn asking for one more is refused.
    let chat = LedgerLimits {
        log_targets: LogTargetRoute::Chat,
        ..LedgerLimits::default()
    };
    let ops = DoppelOps {
        ops: vec![DoppelOp {
            op: "probe".into(),
            prompt: Some("fly logs --no-tail -a other".into()),
            ..DoppelOp::default()
        }],
        ..DoppelOps::default()
    };
    let report = l.apply_ops(&ops, chat, NOW);
    assert!(report.outcomes[0].result.is_err());
    assert_eq!(l.knowledge.live_targets().count(), MAX_LOG_TARGETS);
    // The fourth part says why it is not read.
    let parts = l.understanding.parts();
    let unread: Vec<_> = parts
        .iter()
        .filter_map(|p| operate_sight(p, &l.knowledge))
        .filter(|s| matches!(s.status, SightStatus::NotPossible { .. }))
        .collect();
    assert_eq!(unread.len(), 2, "{unread:?}");
    assert!(unread.iter().all(|s| {
        s.status.why() == Some("doppel already counts errors in 3 places in this project")
    }));
}

#[test]
fn operate_sight_follows_the_target_and_its_failure() {
    let (mut l, id) = watched();
    let sight = |l: &Ledger| {
        let parts = l.understanding.parts();
        let p = parts.iter().find(|p| p.id == id).unwrap();
        operate_sight(p, &l.knowledge).unwrap()
    };
    // Not asked yet: the next question carries it.
    assert_eq!(sight(&l).what, "errors from Application Insights `web-ai`");
    assert_eq!(sight(&l).status, SightStatus::Waiting);
    let q = open_check_question(&mut l, false, NOW).unwrap();
    assert_eq!(sight(&l).status, SightStatus::Waiting);
    answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW).unwrap();
    assert_eq!(sight(&l).status, SightStatus::Allowed);
    // Failing reads: why, in code's words; one good read clears it.
    let t = l
        .knowledge
        .log_targets
        .iter_mut()
        .find(|t| t.part.as_deref() == Some(id.as_str()))
        .unwrap();
    t.failures = FAILING_AFTER;
    t.failing = Some(
        "it needs the az extension application-insights; `az extension add -n \
         application-insights` installs it"
            .into(),
    );
    assert!(
        sight(&l)
            .status
            .why()
            .unwrap()
            .contains("it needs the az extension application-insights")
    );
    let t = l
        .knowledge
        .log_targets
        .iter_mut()
        .find(|t| t.part.as_deref() == Some(id.as_str()))
        .unwrap();
    t.failing = None;
    let tid = t.id.clone();
    assert_eq!(sight(&l).status, SightStatus::Allowed);
    // Said no to: it stays so.
    l.knowledge.deny_target(&tid);
    assert_eq!(
        sight(&l).status,
        SightStatus::NotPossible {
            why: "you said no".into()
        }
    );
    // A part the operate stage does not read has no sight of its own.
    let parts = l.understanding.parts();
    let build = parts.iter().find(|p| p.provider == "fly").unwrap();
    assert!(operate_sight(build, &l.knowledge).is_some());
    let mut product = build.clone();
    product.stage = LifeStage::Product;
    assert_eq!(operate_sight(&product, &l.knowledge), None);
    // A watcher that is not read yet says so.
    let mut sentry = build.clone();
    sentry.stage = LifeStage::Observe;
    sentry.provider = "sentry";
    sentry.id = "u-sentry";
    assert_eq!(
        operate_sight(&sentry, &l.knowledge).unwrap().status,
        SightStatus::NotPossible {
            why: "reading errors from Sentry is not supported yet".into()
        }
    );
}

#[test]
fn target_item_says_what_is_read_and_what_leaves_the_computer() {
    let azure = LogTarget {
        provider: LogProvider::AppInsights,
        label: "Application Insights `web-ai`".into(),
        ..LogTarget::default()
    };
    let (label, note) = target_item(&azure);
    assert_eq!(
        label,
        "count errors and failed requests in Application Insights `web-ai` every 30 minutes"
    );
    assert_eq!(
        note,
        "I only count and group them. Up to three cleaned-up examples of a new error leave this \
         computer so the model can describe it."
    );
    let fly = LogTarget {
        provider: LogProvider::Fly,
        label: "fly app shop-web".into(),
        was: Some("fly logs -a shop-web".into()),
        ..LogTarget::default()
    };
    let (label, note) = target_item(&fly);
    assert_eq!(label, "count errors in fly app shop-web every 15 minutes");
    assert!(note.starts_with(
        "I used to read `fly logs -a shop-web` every heartbeat. I now count errors instead of \
         reading lines."
    ));
}

#[test]
fn the_explain_prompt_names_its_part_and_what_is_not_watched() {
    let (l, id) = watched();
    let m = LogMaterial {
        label: "Application Insights `web-ai`".into(),
        count: 31,
        class: Some("NullReferenceException".into()),
        samples: vec!["Object reference not set to an instance of an object.".into()],
        azure: true,
        part: l.understanding.part_line(&id),
        not_watched: vec![
            "errors from Sentry `web` (reading errors from Sentry is not \
                           supported yet)"
                .into(),
        ],
        ..LogMaterial::default()
    };
    let job = job("This run: web-ai.", &m);
    assert!(job.tool_less);
    assert!(
        job.prompt
            .contains("The errors come from Application Insights `web-ai` (infra/main.bicep:12)."),
        "{}",
        job.prompt
    );
    assert!(job.prompt.contains(
        "doppel cannot see: errors from Sentry `web` (reading errors from Sentry is not \
         supported yet)."
    ));
    assert!(job.prompt.contains("31 exceptions between"));
    // Nothing to say: the section is left out.
    let plain = job_without_place();
    assert!(!plain.contains("# Where it runs"));
}

fn job(this_run: &str, m: &LogMaterial) -> StepJob {
    let duty = Duty {
        kind: DutyKind::Operate,
        ..Duty::default()
    };
    crate::doppel::duty::work::job(&duty, this_run, &Material::Logs(Box::new(m.clone())), 0)
        .unwrap()
}

fn job_without_place() -> String {
    job("This run.", &LogMaterial::default()).prompt
}

#[test]
fn the_azure_window_ends_ten_minutes_ago_and_late_rows_are_read_next_time() {
    let mut t = LogTarget {
        provider: LogProvider::AppInsights,
        scope: scope(&[("app", "web-ai"), ("resource_group", "rg")]),
        status: ProbeStatus::Allowed,
        ..LogTarget::default()
    };
    let now = NOW + 999;
    let (from, to) = next_window(&t, now).unwrap();
    assert_eq!(to, NOW - AZURE_LAG_MS);
    assert_eq!(from, to - FIRST_BACK_MS);
    t.covered_until_ms = to;
    // At most every 30 minutes.
    assert_eq!(next_window(&t, now + 20 * MINUTE_MS), None);
    // The next window starts where this one ended: a row that reached Azure
    // after this read, stamped after `to`, is read then.
    let (next_from, next_to) = next_window(&t, now + AZURE_READ_EVERY_MS).unwrap();
    assert_eq!(
        (next_from, next_to),
        (to, NOW + AZURE_READ_EVERY_MS - AZURE_LAG_MS)
    );
    // Both shapes over exactly that window.
    let fetches = t
        .provider
        .fetches(&t.scope, &t.limits, next_from, next_to)
        .unwrap();
    assert!(
        fetches[0].argv[9]
            .contains("between (datetime(2026-12-04T11:50:00Z) .. datetime(2026-12-04T12:20:00Z))")
    );
    // Kubernetes and Fly still read up to now, every 15 minutes.
    let fly = LogTarget {
        provider: LogProvider::Fly,
        covered_until_ms: now - READ_EVERY_MS,
        ..LogTarget::default()
    };
    assert_eq!(next_window(&fly, now), Some((now - READ_EVERY_MS, now)));
}

#[test]
fn an_azure_read_counts_a_failure_once_and_says_requests() {
    // An exception that failed its request is one error, not two.
    let read = |format, lines_read, error_lines| LogDigest {
        format,
        lines_read,
        error_lines,
        ..LogDigest::default()
    };
    let d = combine(vec![
        read(LogFormat::AzureExceptions, 0, 31),
        read(LogFormat::AzureRequests, 1200, 31),
    ]);
    assert_eq!((d.lines_read, d.error_lines), (1200, 31));
    let d = combine(vec![
        read(LogFormat::AzureExceptions, 0, 3),
        read(LogFormat::AzureRequests, 1200, 40),
    ]);
    assert_eq!(d.error_lines, 40);
    // Other reads still add up.
    let d = combine(vec![
        read(LogFormat::Kubernetes, 10, 2),
        read(LogFormat::Kubernetes, 10, 3),
    ]);
    assert_eq!(d.error_lines, 5);

    // Closing says requests where a log says lines.
    let t = LogTarget {
        id: "t1".into(),
        provider: LogProvider::AppInsights,
        label: "Application Insights `web-ai`".into(),
        status: ProbeStatus::Allowed,
        ..LogTarget::default()
    };
    let start = NOW - 4 * HOUR_MS;
    let windows: Vec<LogWindow> = (0..8)
        .map(|i| {
            let from = start + i * 30 * MINUTE_MS;
            LogWindow {
                start_ms: from,
                end_ms: from + 30 * MINUTE_MS,
                asked_from_ms: from,
                asked_to_ms: from + 30 * MINUTE_MS,
                lines_read: 200,
                ..LogWindow::default()
            }
        })
        .collect();
    let open = [Duty {
        id: "d1".into(),
        kind: DutyKind::Operate,
        subject: "logs:t1:ab12cd34".into(),
        state: DutyState::Waiting,
        ..Duty::default()
    }];
    let verdicts = judge(&JudgeInput {
        target: &t,
        windows: &windows,
        catalog: &[SignatureState {
            id: "ab12cd34".into(),
            class: Some("NullReferenceException".into()),
            first_seen_ms: start - HOUR_MS,
            last_seen_ms: start - HOUR_MS,
            ..SignatureState::default()
        }],
        open: &open,
        now_ms: NOW,
        offset_min: 0,
    });
    let [LogVerdict::Close { line, .. }] = verdicts.as_slice() else {
        panic!("one close, not {verdicts:?}");
    };
    assert_eq!(
        line,
        "Application Insights `web-ai`: no NullReferenceException for 3 hours over 1200 \
         requests since 09:00. Closed."
    );
}
