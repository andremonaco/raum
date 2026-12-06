//! A probe that reads log lines is paused, said once, and never run or
//! journaled; every other allowed probe still runs (plan 60, P6.2b).

use super::*;
use raum_core::doppel::ProbeStatus;
use raum_core::doppel::knowledge::LOG_READ_PAUSED;

const SLUG: &str = "p";
/// A log read the log target template cannot reproduce (a label
/// selector), so it stays paused (P6.5a).
const LOGS: &str = "kubectl -n app logs -l app=web --tail=200";
/// One it reproduces exactly.
const EXACT: &str = "kubectl -n app logs deploy/web --tail=200";
/// Refused at once on any Mac (nothing listens on port 1): a real run that
/// fails, without the network.
const HEALTH: &str = "curl -sS -m 5 http://127.0.0.1:1/healthz";

fn probe(id: &str, command: &str) -> Probe {
    Probe {
        id: id.into(),
        command: command.into(),
        purpose: "test".into(),
        status: ProbeStatus::Allowed,
        ..Probe::default()
    }
}

fn service_with(probes: Vec<Probe>) -> (tempfile::TempDir, DoppelService) {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    svc.mutate(SLUG, |ledger, _| {
        ledger.knowledge.probes = probes;
        true
    });
    (dir, svc)
}

fn events(svc: &DoppelService) -> Vec<String> {
    svc.thread(SLUG, 50)
        .into_iter()
        .filter(|m| m.role == ThreadRole::Event)
        .map(|m| m.text)
        .collect()
}

#[tokio::test]
async fn a_paused_probe_leaves_nothing_in_the_journal() {
    let (dir, svc) = service_with(vec![probe("logs", LOGS)]);
    assert!(svc.probes_to_run(SLUG).is_empty());
    let stored = svc.ledger(SLUG).knowledge.probes[0].clone();
    assert_eq!(stored.paused.as_deref(), Some(LOG_READ_PAUSED));
    assert_eq!(stored.status, ProbeStatus::Allowed);
    assert_eq!(
        events(&svc),
        [format!(
            "I stopped running `{LOGS}`: it reads log lines, which can carry text from \
             anyone. Before I count its errors instead, I will ask you."
        )]
    );
    // Said once: the next heartbeat pauses nothing new.
    assert!(svc.probes_to_run(SLUG).is_empty());
    assert_eq!(events(&svc).len(), 1);

    // Even handed to the runner it runs nothing, saves nothing and journals
    // nothing: paused, or (an older snapshot) a log read.
    assert!(!svc.observe_probe(SLUG, dir.path(), &stored).await);
    assert!(
        !svc.observe_probe(SLUG, dir.path(), &probe("logs", LOGS))
            .await
    );
    assert!(run_probe(dir.path(), &probe("logs", LOGS)).await.is_none());
    assert_eq!(svc.ledger(SLUG).knowledge.probes[0].last_run_ms, 0);
    assert!(svc.store.read_journal(SLUG).is_empty());
}

#[tokio::test]
async fn an_exactly_reproducible_log_probe_becomes_a_target_and_says_so() {
    let (_dir, svc) = service_with(vec![probe("logs", EXACT)]);
    assert!(svc.probes_to_run(SLUG).is_empty());
    let knowledge = svc.ledger(SLUG).knowledge;
    assert!(knowledge.probes.is_empty(), "the probe is replaced");
    assert_eq!(knowledge.log_targets.len(), 1);
    assert_eq!(knowledge.log_targets[0].status, ProbeStatus::Allowed);
    assert_eq!(
        events(&svc),
        [format!(
            "I used to read `{EXACT}` every heartbeat. I now count its errors instead of \
             reading its lines, from the same place."
        )]
    );
    // Said once, and no question about it.
    assert!(svc.probes_to_run(SLUG).is_empty());
    assert_eq!(events(&svc).len(), 1);
    // The paused one beside it is a proposal for the next check question.
    let (_dir, svc) = service_with(vec![probe("logs", LOGS)]);
    svc.probes_to_run(SLUG);
    let knowledge = svc.ledger(SLUG).knowledge;
    assert_eq!(knowledge.log_targets.len(), 1);
    assert_eq!(knowledge.log_targets[0].status, ProbeStatus::Proposed);
    assert_eq!(knowledge.log_targets[0].probe.as_deref(), Some("logs"));
}

#[tokio::test]
async fn other_probes_still_run() {
    let (dir, svc) = service_with(vec![probe("logs", LOGS), probe("health", HEALTH)]);
    let runnable = svc.probes_to_run(SLUG);
    let ids: Vec<&str> = runnable.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["health"]);
    // A first run that fails is news.
    assert!(svc.observe_probe(SLUG, dir.path(), &runnable[0]).await);
    let ledger = svc.ledger(SLUG);
    let health = ledger
        .knowledge
        .probes
        .iter()
        .find(|p| p.id == "health")
        .unwrap();
    assert!(health.last_run_ms > 0);
    assert_ne!(health.last_exit, Some(0));
    let journal = svc.store.read_journal(SLUG);
    assert_eq!(journal.len(), 1);
    assert_eq!(journal[0].key.as_deref(), Some("operations:health"));
}
