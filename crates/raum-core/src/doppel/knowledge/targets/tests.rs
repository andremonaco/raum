use std::collections::BTreeMap;

use super::*;
use crate::doppel::knowledge::{LOG_READ_PAUSED, Probe};
use crate::doppel::model::{DoppelOp, DoppelOps, Ledger, Refusal};
use crate::doppel::understanding::checks::{
    CheckAnswer, CheckKind, answer_checks, open_check_question,
};
use crate::doppel::{LedgerLimits, LogTargetRoute};

const NOW: u64 = 1_796_000_000_000;

fn scope(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

/// A project studied and shown, so a probe op and the check question may
/// happen.
fn studied() -> Ledger {
    let mut ledger = Ledger::default();
    ledger.understanding.overview.shown_ms = 1;
    ledger.understanding.overview.files_only = true;
    ledger
}

/// An allowed probe, paused because it reads logs, as P6.2b left it.
fn paused(k: &mut Knowledge, id: &str, command: &str) {
    k.probes.push(Probe {
        id: id.into(),
        command: command.into(),
        status: ProbeStatus::Allowed,
        set: Some("q0".into()),
        ..Probe::default()
    });
    k.pause_log_reads();
    assert_eq!(
        k.probes
            .iter()
            .find(|p| p.id == id)
            .unwrap()
            .paused
            .as_deref(),
        Some(LOG_READ_PAUSED),
        "{command}"
    );
}

fn probe_op(command: &str) -> DoppelOps {
    DoppelOps {
        ops: vec![DoppelOp {
            op: "probe".into(),
            prompt: Some(command.into()),
            note: Some("errors of web".into()),
            ..DoppelOp::default()
        }],
        ..DoppelOps::default()
    }
}

#[test]
fn kubernetes_and_fly_targets_build_commands_that_pass_validation() {
    let k8s = scope(&[
        ("context", "prod"),
        ("namespace", "app"),
        ("workload", "deploy/web"),
        ("container", "api"),
    ]);
    let fetches = LogProvider::Kubernetes
        .fetches(&k8s, &LogLimits::new_target(), NOW - 15 * 60_000, NOW)
        .unwrap();
    assert_eq!(fetches.len(), 1);
    assert_eq!(
        fetches[0].argv.join(" "),
        "kubectl --context prod -n app logs deploy/web -c api --since=900s --tail=5000 --timestamps"
    );
    assert_eq!(fetches[0].format, LogFormat::Kubernetes);
    LogProvider::Kubernetes
        .check_fetch(&k8s, &fetches[0].argv)
        .unwrap();

    let fly = scope(&[("app", "web")]);
    let fetches = LogProvider::Fly
        .fetches(&fly, &LogLimits::new_target(), NOW - 60_000, NOW)
        .unwrap();
    assert_eq!(fetches[0].argv.join(" "), "fly logs --no-tail -a web");
    assert_eq!(fetches[0].format, LogFormat::Fly);
    LogProvider::Fly
        .check_fetch(&fly, &fetches[0].argv)
        .unwrap();

    // The runner's check refuses anything else: another program, a command
    // that does not read back as built, one that does not read logs.
    let refuse = |p: LogProvider, cmd: &str| {
        let argv: Vec<String> = cmd.split(' ').map(String::from).collect();
        assert!(p.check_fetch(&k8s, &argv).is_err(), "{cmd}");
    };
    refuse(LogProvider::Kubernetes, "fly logs --no-tail -a web");
    refuse(LogProvider::Kubernetes, "kubectl get pods -n app");
    refuse(LogProvider::Kubernetes, "kubectl logs deploy/web -f");
    refuse(LogProvider::Fly, "fly logs -a web");
    refuse(LogProvider::Fly, "fly status -a web");
    // A scope without its workload or app builds nothing.
    assert!(
        LogProvider::Kubernetes
            .fetches(&scope(&[("namespace", "app")]), &LogLimits::default(), 0, 1)
            .is_err()
    );
    assert!(
        LogProvider::Fly
            .fetches(&BTreeMap::new(), &LogLimits::default(), 0, 1)
            .is_err()
    );
}

#[test]
fn scope_values_with_flags_spaces_or_shell_are_refused() {
    for bad in [
        "--kubeconfig=/tmp/x",
        "-f",
        "web app",
        "web;rm",
        "$(whoami)",
        "web`id`",
        "",
        "web\napp",
        "'web'",
    ] {
        for (provider, key) in [
            (LogProvider::Kubernetes, "workload"),
            (LogProvider::Kubernetes, "namespace"),
            (LogProvider::Fly, "app"),
        ] {
            let mut s = if provider == LogProvider::Fly {
                scope(&[("app", "web")])
            } else {
                scope(&[("workload", "deploy/web")])
            };
            s.insert(key.into(), bad.into());
            assert!(
                provider
                    .fetches(&s, &LogLimits::new_target(), 0, 1)
                    .is_err(),
                "{key} = {bad:?}"
            );
        }
    }
    // A chat turn cannot sneak one in either.
    let mut k = Knowledge::default();
    for cmd in ["kubectl logs -n -f deploy/web", "fly logs --no-tail -a=-x"] {
        if let Ok(argv) = validate_probe(cmd) {
            assert!(
                k.propose_log_target(&argv, TargetOrigin::Chat, NOW)
                    .is_err(),
                "{cmd}"
            );
        }
    }
    assert!(k.log_targets.is_empty());
}

#[test]
fn a_log_read_from_a_chat_turn_becomes_a_target_proposal() {
    let mut ledger = studied();
    let chat = LedgerLimits {
        log_targets: LogTargetRoute::Chat,
        ..LedgerLimits::default()
    };
    let report = ledger.apply_ops(
        &probe_op("kubectl --context prod -n app logs deploy/web --since=24h --tail=100000"),
        chat,
        NOW,
    );
    assert!(report.outcomes[0].result.is_ok(), "{:?}", report.outcomes);
    assert!(ledger.knowledge.probes.is_empty(), "never a probe");
    let t = &ledger.knowledge.log_targets[0];
    assert_eq!(t.status, ProbeStatus::Proposed);
    assert_eq!(t.origin, TargetOrigin::Chat);
    assert!(t.notify);
    // Where it reads is taken; how much is the target's own.
    assert_eq!(t.limits, LogLimits::new_target());
    assert_eq!(t.label, "deploy/web in namespace app (context prod)");
    assert_eq!(
        t.command(),
        "kubectl --context prod -n app logs deploy/web --since=3600s --tail=5000 --timestamps"
    );
    // The same place twice is one target; a fourth place is refused.
    let again = ledger.apply_ops(
        &probe_op("kubectl --context prod -n app logs deploy/web"),
        chat,
        NOW,
    );
    assert_eq!(again.outcomes[0].result, Err(Refusal::Invalid));
    for app in ["a1", "a2", "a3"] {
        ledger.apply_ops(
            &probe_op(&format!("fly logs --no-tail -a {app}")),
            chat,
            NOW,
        );
    }
    assert_eq!(ledger.knowledge.log_targets.len(), MAX_LOG_TARGETS);
}

#[test]
fn a_log_read_from_a_background_look_is_dropped() {
    let mut ledger = studied();
    for limits in [
        LedgerLimits::default(),
        LedgerLimits {
            observe_auto: true,
            ..LedgerLimits::default()
        },
    ] {
        let report = ledger.apply_ops(&probe_op("fly logs --no-tail -a web"), limits, NOW);
        assert_eq!(report.outcomes[0].result, Err(Refusal::NotHere));
    }
    assert!(ledger.knowledge.log_targets.is_empty());
    assert!(ledger.knowledge.probes.is_empty());
    // A status probe from a look is still a probe.
    let report = ledger.apply_ops(&probe_op("fly status -a web"), LedgerLimits::default(), NOW);
    assert!(report.outcomes[0].result.is_ok());
}

#[test]
fn a_target_waits_for_a_click_even_when_observe_is_auto() {
    let mut ledger = studied();
    let auto = LedgerLimits {
        observe_auto: true,
        log_targets: LogTargetRoute::Chat,
        ..LedgerLimits::default()
    };
    ledger.apply_ops(&probe_op("fly logs --no-tail -a web"), auto, NOW);
    let id = ledger.knowledge.log_targets[0].id.clone();
    assert_eq!(
        ledger.knowledge.log_targets[0].status,
        ProbeStatus::Proposed
    );
    assert_eq!(ledger.knowledge.allowed_targets().count(), 0);
    // It is an item of the next check question, and only the click allows
    // it.
    let q = open_check_question(&mut ledger, false, NOW).unwrap();
    assert_eq!(q.items.len(), 1);
    let item = &q.items[0];
    assert_eq!(
        (item.kind, item.key.as_str()),
        (CheckKind::Errors, id.as_str())
    );
    assert_eq!(item.label, "count errors in fly app web every 15 minutes");
    assert!(
        item.note
            .as_deref()
            .unwrap()
            .starts_with("I only count and group them.")
    );
    assert_eq!(
        ledger.knowledge.log_targets[0].status,
        ProbeStatus::Proposed
    );
    let out = answer_checks(&mut ledger, &q.id, CheckAnswer::Allow, NOW).unwrap();
    assert_eq!(out.allowed, 1);
    let t = &ledger.knowledge.log_targets[0];
    assert_eq!(t.status, ProbeStatus::Allowed);
    assert_eq!(t.allowed_by, Some(Origin::DeveloperClick));
}

#[test]
fn a_paused_log_probe_stays_paused_and_is_not_asked_about() {
    for command in [
        "kubectl --context prod -n app logs deploy/web --since 1h --tail 200",
        "kubectl -n app logs -l app=web",
        "journalctl -u web --since 1h --no-pager",
    ] {
        let mut ledger = studied();
        paused(&mut ledger.knowledge, "p", command);
        // Paused once: a later call stops nothing more.
        assert!(ledger.knowledge.pause_log_reads().is_empty(), "{command}");
        let probe = &ledger.knowledge.probes[0];
        assert_eq!(probe.status, ProbeStatus::Allowed, "{command}");
        assert!(ledger.knowledge.runnable_probes().next().is_none());
        assert!(ledger.knowledge.log_targets.is_empty(), "{command}");
        // Nothing to ask about it: a part of the project model gets its
        // own proposal.
        assert!(
            open_check_question(&mut ledger, false, NOW).is_none(),
            "{command}"
        );
    }
}

#[test]
fn forget_never_removes_a_target() {
    let mut ledger = studied();
    let chat = LedgerLimits {
        log_targets: LogTargetRoute::Chat,
        ..LedgerLimits::default()
    };
    ledger.apply_ops(&probe_op("fly logs --no-tail -a web"), chat, NOW);
    let id = ledger.knowledge.log_targets[0].id.clone();
    for limits in [chat, LedgerLimits::default()] {
        let report = ledger.apply_ops(
            &DoppelOps {
                ops: vec![DoppelOp {
                    op: "forget".into(),
                    id: Some(id.clone()),
                    ..DoppelOp::default()
                }],
                ..DoppelOps::default()
            },
            limits,
            NOW,
        );
        assert_eq!(report.outcomes[0].result, Err(Refusal::NotFound));
    }
    assert_eq!(ledger.knowledge.log_targets.len(), 1);
    // Only the owner's Remove takes it away.
    assert!(ledger.knowledge.remove_target(&id));
    assert!(ledger.knowledge.log_targets.is_empty());
}
