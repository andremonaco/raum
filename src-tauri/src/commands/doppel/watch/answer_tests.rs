//! What a poll says about the keys it did not return: a capped poll judges
//! only what it returned, and the deployments watch judges each environment
//! it read (plan 40, P4.2).

use super::*;
use raum_core::doppel::Ledger;
use serde_json::json;

fn alert(number: u64, severity: &str) -> Value {
    json!({ "number": number, "security_advisory": { "severity": severity } })
}

fn keys(report: &WatchReport, watch: &str) -> Vec<String> {
    report
        .judged
        .iter()
        .filter(|(w, _)| w == watch)
        .flat_map(|(_, keys)| keys.clone())
        .collect()
}

#[test]
fn capped_watch_absence_is_not_evidence() {
    // Eight high alerts: every one is reported, the poll is complete.
    let eight: Vec<Value> = (1..=8).map(|n| alert(n, "high")).collect();
    let mut report = WatchReport::default();
    report.record_poll(
        WATCH_SECURITY_ALERTS,
        security_alerts_polled(&Value::Array(eight.clone())),
    );
    assert_eq!(report.collected, vec![WATCH_SECURITY_ALERTS.to_string()]);
    assert!(report.capped.is_empty());
    let mut ledger = Ledger::default();
    let collected: Vec<&str> = report.collected.iter().map(String::as_str).collect();
    ledger.reconcile_facts(&collected, &report.facts, 1);
    assert_eq!(ledger.facts.len(), 8);

    // Three critical alerts arrive and push three highs past the cap.
    let mut eleven: Vec<Value> = (9..=11).map(|n| alert(n, "critical")).collect();
    eleven.extend(eight);
    let polled = security_alerts_polled(&Value::Array(eleven));
    assert!(polled.capped);
    let mut report = WatchReport::default();
    report.record_poll(WATCH_SECURITY_ALERTS, polled);
    assert!(report.collected.is_empty(), "never cleared wholesale");
    assert_eq!(report.capped, vec![WATCH_SECURITY_ALERTS.to_string()]);
    let judged = keys(&report, WATCH_SECURITY_ALERTS);
    let returned: Vec<String> = report.facts.iter().map(|f| f.key.clone()).collect();
    assert_eq!(judged, returned, "exactly the keys it returned");
    for n in 6..=8 {
        assert!(!judged.contains(&format!("security_alerts:{n}")));
    }
    // Their facts stay: the watch is not counted as collected.
    ledger.reconcile_facts(&[], &report.facts, 2);
    for n in 6..=8 {
        assert!(ledger.facts.contains_key(&format!("security_alerts:{n}")));
    }
}

#[test]
fn eight_severe_alerts_are_not_capped() {
    let eight: Vec<Value> = (1..=8).map(|n| alert(n, "critical")).collect();
    assert!(!security_alerts_polled(&Value::Array(eight)).capped);
    // Low alerts past the cap fold into one line and drop nothing.
    let many: Vec<Value> = (1..=30).map(|n| alert(n, "low")).collect();
    assert!(!security_alerts_polled(&Value::Array(many)).capped);
}

#[test]
fn cargo_audit_past_the_cap_is_capped() {
    let vuln = |n: u64| json!({ "advisory": { "id": format!("RUSTSEC-2024-{n}") }, "package": { "name": "time" } });
    let report =
        |n: u64| json!({ "vulnerabilities": { "list": (0..n).map(vuln).collect::<Vec<_>>() } });
    assert!(!cargo_audit_capped(&report(8)));
    assert!(cargo_audit_capped(&report(9)));
    assert_eq!(
        parse_cargo_audit(&report(9)).unwrap().len(),
        MAX_FACTS_PER_WATCH
    );
    assert!(!cargo_audit_capped(&json!({})));
}

#[test]
fn pull_requests_past_the_cap_are_capped() {
    let waiting: Vec<Value> = (1..=6)
        .map(|n| json!({ "number": n, "title": "t", "url": "u", "author": { "login": "kim" } }))
        .collect();
    let mine: Vec<Value> = (10..=12)
        .map(|n| json!({ "number": n, "title": "t", "url": "u", "reviewDecision": "CHANGES_REQUESTED" }))
        .chain([json!({ "number": 13, "reviewDecision": "APPROVED" })])
        .collect();
    let (waiting, mine) = (Value::Array(waiting), Value::Array(mine));
    assert_eq!(waiting_pull_requests(&waiting, &mine), 9);
    assert_eq!(
        parse_pull_requests(&waiting, &mine).len(),
        MAX_FACTS_PER_WATCH
    );
    assert_eq!(waiting_pull_requests(&json!([]), &json!([])), 0);
}

#[test]
fn deployments_judge_each_environment_read() {
    let failed = json!([{ "state": "failure", "description": "Crashed" }]);
    let facts: Vec<Fact> = parse_deployment_status("production", &failed)
        .into_iter()
        .collect();
    let read = ["production".to_string(), "preview".to_string()];
    let mut report = WatchReport::default();
    report.record_poll(WATCH_DEPLOYMENTS, deployments_polled(facts, &read));
    assert!(report.collected.is_empty());
    assert_eq!(
        keys(&report, WATCH_DEPLOYMENTS),
        vec![
            "deployments:production".to_string(),
            "deployments:preview".to_string()
        ]
    );
    assert_eq!(report.facts.len(), 1);
    // A known failure in an environment it did not read stays as it was.
    let mut ledger = Ledger::default();
    ledger.reconcile_facts(
        &[],
        &parse_deployment_status("staging", &failed)
            .into_iter()
            .collect::<Vec<_>>(),
        1,
    );
    ledger.reconcile_facts(&[], &report.facts, 2);
    assert!(ledger.facts.contains_key("deployments:staging"));
}
