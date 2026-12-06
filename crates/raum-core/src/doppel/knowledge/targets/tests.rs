use std::collections::BTreeMap;

use super::*;
use crate::doppel::model::{DoppelOp, DoppelOps, Ledger, Refusal};
use crate::doppel::understanding::checks::{
    CheckAnswer, CheckKind, answer_checks, leave_out, open_check_question,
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
fn an_exactly_reproducible_kubectl_probe_becomes_an_allowed_target() {
    let mut k = Knowledge::default();
    paused(
        &mut k,
        "p1",
        "kubectl --context prod -n app logs deploy/web -c api --since=2h --tail=200 --timestamps",
    );
    paused(&mut k, "p2", "kubectl -n app logs deploy/worker --tail=200");
    paused(&mut k, "p3", "flyctl logs --app web --no-tail");
    let done = k.convert_paused_probes(NOW);
    assert_eq!(done.len(), 3);
    assert!(
        done.iter().all(|c| matches!(c, Converted::Exactly { .. })),
        "{done:?}"
    );
    assert!(k.probes.is_empty(), "the probes are replaced");
    let by_label: BTreeMap<&str, &LogTarget> = k
        .log_targets
        .iter()
        .map(|t| (t.label.as_str(), t))
        .collect();
    let api = by_label["deploy/web container api in namespace app (context prod)"];
    assert_eq!(api.status, ProbeStatus::Allowed);
    assert_eq!(api.origin, TargetOrigin::Probe);
    assert_eq!(
        api.scope,
        scope(&[
            ("context", "prod"),
            ("namespace", "app"),
            ("workload", "deploy/web"),
            ("container", "api"),
        ])
    );
    assert_eq!(
        api.limits,
        LogLimits {
            since_s: Some(7200),
            tail: Some(200),
        }
    );
    assert_eq!(
        by_label["fly app web"].command(),
        "fly logs --no-tail -a web"
    );
    // The acceptance case: no question is asked for any of them.
    let mut ledger = studied();
    ledger.knowledge = k;
    assert!(open_check_question(&mut ledger, false, NOW).is_none());
    // Converting again changes nothing.
    assert!(ledger.knowledge.convert_paused_probes(NOW).is_empty());
}

#[test]
fn a_converted_target_never_reads_more_than_its_probe_did() {
    let mut k = Knowledge::default();
    paused(
        &mut k,
        "p1",
        "kubectl -n app logs deploy/web --since=30m --tail=200",
    );
    k.convert_paused_probes(NOW);
    let t = &k.log_targets[0];
    for window_ms in [60_000, 15 * 60_000, 60 * 60_000, 24 * 60 * 60_000] {
        let f = t
            .provider
            .fetches(&t.scope, &t.limits, NOW - window_ms, NOW)
            .unwrap();
        let argv = &f[0].argv;
        let since: u64 = argv
            .iter()
            .find_map(|a| a.strip_prefix("--since="))
            .and_then(|s| s.strip_suffix('s'))
            .unwrap()
            .parse()
            .unwrap();
        let tail: u32 = argv
            .iter()
            .find_map(|a| a.strip_prefix("--tail="))
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            since <= 1800 && since <= window_ms.div_ceil(1000),
            "{argv:?}"
        );
        assert!(tail <= 200, "{argv:?}");
    }
    // Without a tail the probe read everything; the target reads at most
    // its own cap.
    let mut k = Knowledge::default();
    paused(&mut k, "p1", "kubectl -n app logs deploy/web");
    k.convert_paused_probes(NOW);
    assert_eq!(k.log_targets[0].limits.tail, Some(DEFAULT_TAIL));
    assert_eq!(k.log_targets[0].status, ProbeStatus::Allowed);
}

#[test]
fn a_probe_with_a_selector_previous_or_all_containers_stays_paused_and_asks() {
    let mut ledger = studied();
    let k = &mut ledger.knowledge;
    paused(k, "sel", "kubectl -n app logs -l app=web --tail=100");
    paused(k, "prev", "kubectl -n app logs web-7d9f --previous");
    let done = k.convert_paused_probes(NOW);
    assert_eq!(done.len(), 2);
    assert!(
        done.iter().all(|c| matches!(c, Converted::Proposed { .. })),
        "{done:?}"
    );
    // Both probes stay paused, each with exactly one proposal standing for
    // it, built from what carries over.
    for id in ["sel", "prev"] {
        let probe = k.probes.iter().find(|p| p.id == id).unwrap();
        assert_eq!(probe.paused.as_deref(), Some(LOG_READ_PAUSED));
        let standing: Vec<&LogTarget> = k
            .log_targets
            .iter()
            .filter(|t| t.probe.as_deref() == Some(id))
            .collect();
        assert_eq!(standing.len(), 1, "{id}");
        assert_eq!(standing[0].status, ProbeStatus::Proposed);
    }
    let sel = k
        .log_targets
        .iter()
        .find(|t| t.probe.as_deref() == Some("sel"))
        .unwrap();
    assert_eq!(sel.scope["workload"], "deploy/web");
    assert_eq!(sel.limits.tail, Some(100));
    // `--all-containers` never passed the read-only test, so that probe
    // never ran and has nothing to carry over.
    assert!(validate_probe("kubectl -n app logs deploy/web --all-containers").is_err());

    // The next check question carries them; it has none of its own.
    let q = open_check_question(&mut ledger, false, NOW).unwrap();
    assert_eq!(q.items.len(), 2);
    for item in &q.items {
        assert_eq!(item.kind, CheckKind::Errors);
        let note = item.note.as_deref().unwrap();
        assert!(
            note.starts_with("I used to read `kubectl -n app logs"),
            "{note}"
        );
        assert!(
            note.contains("I now count errors instead of reading lines."),
            "{note}"
        );
    }
    // Allowed: the targets run, the probes they stand for are gone.
    answer_checks(&mut ledger, &q.id, CheckAnswer::Allow, NOW).unwrap();
    assert_eq!(ledger.knowledge.allowed_targets().count(), 2);
    assert!(ledger.knowledge.probes.is_empty());
}

#[test]
fn journalctl_probes_stay_paused_and_ask() {
    let mut ledger = studied();
    paused(
        &mut ledger.knowledge,
        "j",
        "journalctl -u web --since 1h --no-pager",
    );
    assert!(ledger.knowledge.convert_paused_probes(NOW).is_empty());
    assert!(ledger.knowledge.log_targets.is_empty());
    let probe = &ledger.knowledge.probes[0];
    assert_eq!(probe.paused.as_deref(), Some(LOG_READ_PAUSED));
    assert_eq!(probe.status, ProbeStatus::Allowed);
    // Asked once in the next question; either answer stops it for good.
    let q = open_check_question(&mut ledger, false, NOW).unwrap();
    assert_eq!(q.items.len(), 1);
    assert_eq!(q.items[0].key, "j");
    assert_eq!(q.items[0].kind, CheckKind::Errors);
    assert!(q.items[0].label.starts_with("stop `journalctl -u web"));
    let out = answer_checks(&mut ledger, &q.id, CheckAnswer::Allow, NOW).unwrap();
    assert_eq!(out.allowed, 0);
    assert_eq!(ledger.knowledge.probes[0].status, ProbeStatus::Denied);
    assert!(ledger.knowledge.runnable_probes().next().is_none());
}

#[test]
fn not_this_one_denies_the_paused_probe() {
    for how in ["not these", "leave out"] {
        let mut ledger = studied();
        paused(
            &mut ledger.knowledge,
            "sel",
            "kubectl -n app logs -l app=web",
        );
        ledger.knowledge.convert_paused_probes(NOW);
        let q = open_check_question(&mut ledger, false, NOW).unwrap();
        let key = q.items[0].key.clone();
        let answer = if how == "leave out" {
            leave_out(&mut ledger, &q.id, &key).unwrap();
            CheckAnswer::Allow
        } else {
            CheckAnswer::NotThese
        };
        let out = answer_checks(&mut ledger, &q.id, answer, NOW).unwrap();
        assert_eq!(out.allowed, 0, "{how}");
        let k = &ledger.knowledge;
        assert_eq!(k.log_targets[0].status, ProbeStatus::Denied, "{how}");
        assert_eq!(k.probes[0].status, ProbeStatus::Denied, "{how}");
        assert_eq!(k.allowed_targets().count(), 0);
        // Not proposed again, and nothing is asked again.
        assert!(ledger.knowledge.convert_paused_probes(NOW).is_empty());
        ledger.understanding.last_question_ms = 0;
        assert!(
            open_check_question(&mut ledger, false, NOW).is_none(),
            "{how}"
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
