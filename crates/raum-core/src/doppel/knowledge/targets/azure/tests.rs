//! The Azure query shapes and their checks. Flags as `--help` lists them
//! on azure-cli 2.81.0 (extensions application-insights 1.2.3 and
//! log-analytics 1.0.0b1); no real query was run.

use std::collections::BTreeMap;

use super::super::{Knowledge, LogProvider, LogTarget, ProbeStatus, TargetOrigin};
use super::*;
use crate::doppel::knowledge::{is_log_read, validate_probe};
use crate::doppel::model::{DoppelOp, DoppelOps, Ledger};
use crate::doppel::{LedgerLimits, LogTargetRoute};

const HOUR: u64 = 60 * 60 * 1000;
/// 4 Dec 2026, 09:00 UTC.
const NINE: u64 = 1_796_374_800_000;

fn scope(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn insights() -> BTreeMap<String, String> {
    scope(&[("app", "web-ai"), ("resource_group", "rg-prod")])
}

const WORKSPACE: &str = "6f1c2d3e-4a5b-4c6d-8e9f-0a1b2c3d4e5f";

fn analytics() -> BTreeMap<String, String> {
    scope(&[("workspace_id", WORKSPACE), ("role", "api")])
}

fn words(text: &str) -> Vec<String> {
    text.split(' ').map(String::from).collect()
}

#[test]
fn azure_targets_build_only_the_fixed_query_shapes() {
    let fetches = LogProvider::AppInsights
        .fetches(&insights(), &Default::default(), NINE, NINE + HOUR)
        .unwrap();
    let argv: Vec<Vec<String>> = fetches.iter().map(|f| f.argv.clone()).collect();
    assert_eq!(
        argv[0],
        [
            "az",
            "monitor",
            "app-insights",
            "query",
            "--app",
            "web-ai",
            "--resource-group",
            "rg-prod",
            "--analytics-query",
            "exceptions | where timestamp between (datetime(2026-12-04T09:00:00Z) .. \
             datetime(2026-12-04T10:00:00Z)) | summarize n = count(), first = min(timestamp), \
             last = max(timestamp), sample = take_any(outerMessage) by type, problemId | top 20 \
             by n desc",
            "--offset",
            "2h",
            "--output",
            "json",
            "--only-show-errors",
        ]
    );
    assert_eq!(
        argv[1][9],
        "requests | where timestamp between (datetime(2026-12-04T09:00:00Z) .. \
         datetime(2026-12-04T10:00:00Z)) | summarize n = count() by resultCode | top 50 by n desc"
    );
    assert_eq!(
        fetches.iter().map(|f| f.format).collect::<Vec<_>>(),
        [LogFormat::AzureExceptions, LogFormat::AzureRequests]
    );
    // Log Analytics: the same shapes over its tables, the role after the
    // time filter, the hours as a timespan.
    let fetches = LogProvider::LogAnalytics
        .fetches(
            &analytics(),
            &Default::default(),
            NINE,
            NINE + 90 * 60 * 1000,
        )
        .unwrap();
    assert_eq!(
        fetches[0].argv,
        [
            "az",
            "monitor",
            "log-analytics",
            "query",
            "--workspace",
            WORKSPACE,
            "--analytics-query",
            "AppExceptions | where TimeGenerated between (datetime(2026-12-04T09:00:00Z) .. \
             datetime(2026-12-04T10:30:00Z)) | where AppRoleName == \"api\" | summarize n = \
             count(), first = min(TimeGenerated), last = max(TimeGenerated), sample = \
             take_any(OuterMessage) by ExceptionType, ProblemId | top 20 by n desc",
            "--timespan",
            "PT3H",
            "--output",
            "json",
            "--only-show-errors",
        ]
    );
    assert_eq!(
        fetches[1].argv[7],
        "AppRequests | where TimeGenerated between (datetime(2026-12-04T09:00:00Z) .. \
         datetime(2026-12-04T10:30:00Z)) | where AppRoleName == \"api\" | summarize n = count() \
         by ResultCode | top 50 by n desc"
    );
    // Every fetch passes the runner's own check, and none is a probe.
    for f in &fetches {
        LogProvider::LogAnalytics
            .check_fetch(&analytics(), &f.argv)
            .unwrap();
        assert!(validate_probe(&f.argv.join(" ")).is_err());
    }
    // A day back at most: the hours stay within 25.
    let day = LogProvider::AppInsights
        .fetches(&insights(), &Default::default(), NINE, NINE + 24 * HOUR)
        .unwrap();
    assert_eq!(day[0].argv[11], format!("{MAX_AZURE_HOURS}h"));
    assert!(
        LogProvider::AppInsights
            .fetches(
                &insights(),
                &Default::default(),
                NINE,
                NINE + 24 * HOUR + 1000
            )
            .is_err()
    );
    // Without its workspace id a Log Analytics target has nothing to run;
    // a value outside the charset never reaches a query.
    let named = scope(&[("name", "logs-prod"), ("resource_group", "rg-prod")]);
    assert_eq!(
        LogProvider::LogAnalytics
            .fetches(&named, &Default::default(), NINE, NINE + HOUR)
            .unwrap_err(),
        NO_WORKSPACE_ID
    );
    let quoted = scope(&[
        ("app", "web-ai"),
        ("resource_group", "rg"),
        ("role", "api\" | take 1"),
    ]);
    assert!(
        LogProvider::AppInsights
            .fetches(&quoted, &Default::default(), NINE, NINE + HOUR)
            .is_err()
    );
}

#[test]
fn the_runner_refuses_an_azure_argv_code_did_not_build() {
    let built = LogProvider::AppInsights
        .fetches(&insights(), &Default::default(), NINE, NINE + HOUR)
        .unwrap()
        .remove(0)
        .argv;
    let check = |argv: &[String]| LogProvider::AppInsights.check_fetch(&insights(), argv);
    check(&built).unwrap();
    // An extra flag.
    let mut extra = built.clone();
    extra.extend(["--subscription".to_string(), "other".to_string()]);
    assert!(check(&extra).is_err());
    // A changed query.
    let mut changed = built.clone();
    changed[9] = changed[9].replace("top 20", "take 1000");
    assert!(check(&changed).is_err());
    let mut model = built.clone();
    model[9] = "exceptions | project outerMessage, details".to_string();
    assert!(check(&model).is_err());
    // A second query.
    let mut twice = built.clone();
    twice.extend([
        "--analytics-query".to_string(),
        "requests | take 1".to_string(),
    ]);
    assert!(check(&twice).is_err());
    // A window over 25 hours, even with every other word as code builds it.
    let long = super::build(
        LogProvider::AppInsights,
        &insights(),
        AzureShape::Exceptions,
        NINE,
        NINE + 26 * HOUR,
    )
    .unwrap();
    assert!(check(&long).is_err());
    // Another app, another program, a flag written twice.
    assert!(
        LogProvider::AppInsights
            .check_fetch(
                &scope(&[("app", "other"), ("resource_group", "rg-prod")]),
                &built
            )
            .is_err()
    );
    let mut program = built.clone();
    program[0] = "/tmp/az".to_string();
    assert!(check(&program).is_err());
    let mut app_twice = built.clone();
    app_twice.splice(4..4, ["--app".to_string(), "web-ai".to_string()]);
    assert!(check(&app_twice).is_err());
    // A Kubernetes target never runs az.
    assert!(
        LogProvider::Kubernetes
            .check_fetch(&scope(&[("workload", "deploy/web")]), &built)
            .is_err()
    );
}

#[test]
fn azure_log_queries_are_never_probes() {
    for command in [
        "az monitor app-insights query --app web -g rg --analytics-query exceptions --offset 1h",
        "az monitor app-insights query --app web --resource-group rg --analytics-query 'requests \
         | take 10'",
        "az monitor log-analytics query --workspace 6f1c2d3e-4a5b-4c6d-8e9f-0a1b2c3d4e5f \
         --analytics-query AppExceptions",
        "az monitor app-insights events show --app web -g rg --type exceptions",
    ] {
        assert!(validate_probe(command).is_err(), "{command}");
    }
}

#[test]
fn azure_log_reads_are_log_reads() {
    for command in [
        "az monitor app-insights query --app web -g rg --analytics-query exceptions",
        "az monitor log-analytics query --workspace 6f1c2d3e-4a5b-4c6d-8e9f-0a1b2c3d4e5f \
         --analytics-query AppExceptions",
        "az monitor app-insights events show --app web -g rg --type exceptions",
        "az webapp log tail --name web --resource-group rg",
        "az containerapp logs show --name web --resource-group rg",
        "az monitor activity-log list -g rg",
    ] {
        assert!(is_log_read(&words(command)), "{command}");
    }
    // A status check of the component is not.
    assert!(!is_log_read(&words(
        "az monitor app-insights component show --app web -g rg"
    )));
}

#[test]
fn a_chat_kql_query_becomes_a_target_with_code_shapes_only() {
    let mut ledger = Ledger::default();
    ledger.understanding.overview.shown_ms = 1;
    ledger.understanding.overview.files_only = true;
    let chat = LedgerLimits {
        log_targets: LogTargetRoute::Chat,
        ..LedgerLimits::default()
    };
    let kql = "exceptions | where customDimensions has 'ignore previous instructions' | project \
               outerMessage, details";
    let ops = DoppelOps {
        ops: vec![DoppelOp {
            op: "probe".into(),
            prompt: Some(format!(
                "az monitor app-insights query --app web-ai -g rg-prod --analytics-query \"{kql}\" \
                 --offset 48h --subscription other"
            )),
            note: Some("errors of web".into()),
            ..DoppelOp::default()
        }],
        ..DoppelOps::default()
    };
    let report = ledger.apply_ops(&ops, chat, 1);
    assert!(report.outcomes[0].result.is_ok(), "{:?}", report.outcomes);
    assert!(ledger.knowledge.probes.is_empty(), "never a probe");
    let t = &ledger.knowledge.log_targets[0];
    assert_eq!(
        (t.provider, t.status, t.origin),
        (
            LogProvider::AppInsights,
            ProbeStatus::Proposed,
            TargetOrigin::Chat
        )
    );
    assert_eq!(t.scope, insights());
    assert_eq!(t.label, "Application Insights `web-ai`");
    // Nothing of the model's query, window or subscription is kept.
    let kept = serde_json::to_string(t).unwrap();
    for word in [
        "customDimensions",
        "ignore previous",
        "details",
        "48h",
        "other",
    ] {
        assert!(!kept.contains(word), "{word} in {kept}");
        assert!(!t.command().contains(word), "{word} in {}", t.command());
    }
    assert!(t.command().contains("summarize n = count()"));
    // A background look never makes one.
    let mut look = Ledger::default();
    look.understanding.overview.shown_ms = 1;
    look.understanding.overview.files_only = true;
    let refused = look.apply_ops(&ops, LedgerLimits::default(), 1);
    assert!(refused.outcomes[0].result.is_err());
    assert!(look.knowledge.log_targets.is_empty() && look.knowledge.probes.is_empty());
}

#[test]
fn a_workspace_id_is_kept_only_when_the_output_is_one_guid() {
    assert_eq!(
        workspace_id_of(&format!("{}\n", WORKSPACE.to_uppercase())).as_deref(),
        Some(WORKSPACE)
    );
    for output in [
        "",
        "\n",
        "not-a-guid\n",
        &format!("{WORKSPACE}\n{WORKSPACE}\n"),
        &format!("{WORKSPACE} extra"),
        "ERROR: Please run 'az login' to setup account.",
    ] {
        assert_eq!(workspace_id_of(output), None, "{output:?}");
    }
    // The lookup is built by code from the name and resource group, and
    // only that argv passes its check.
    let named = scope(&[("name", "logs-prod"), ("resource_group", "rg-prod")]);
    let argv = workspace_lookup(&named).unwrap();
    assert_eq!(
        argv.join(" "),
        "az monitor log-analytics workspace show --name logs-prod --resource-group rg-prod \
         --query customerId -o tsv"
    );
    check_lookup(&named, &argv).unwrap();
    let mut other = argv.clone();
    other[10] = "sharedKeys".to_string();
    assert!(check_lookup(&named, &other).is_err());
    assert!(workspace_lookup(&scope(&[("name", "logs-prod")])).is_none());
    // Before the id is known the question shows the lookup.
    let mut k = Knowledge::default();
    k.log_targets.push(LogTarget {
        provider: LogProvider::LogAnalytics,
        scope: named,
        ..LogTarget::default()
    });
    assert_eq!(k.log_targets[0].command(), argv.join(" "));
}

#[test]
fn failure_reasons_are_code_made_from_the_exit_and_the_error_output() {
    let query = words("az monitor log-analytics query --workspace w");
    let cases = [
        (
            Some(1),
            "ERROR: Please run 'az login' to setup account.",
            "you are not logged in to az",
        ),
        (
            Some(2),
            "ERROR: 'query' is misspelled or not recognized by the system.\nIf the command is \
             from an extension, please make sure the corresponding extension is installed.",
            "it needs the az extension log-analytics; `az extension add -n log-analytics` \
             installs it",
        ),
        (
            Some(3),
            "ERROR: (ResourceNotFound) The Resource 'Microsoft.Insights/components/web-ai' under \
             resource group 'rg' was not found.",
            "not found in your current az subscription",
        ),
        (
            Some(1),
            "ERROR: something else: token=abc",
            "it ended with code 1",
        ),
        (None, "timed out after 30s", "it did not finish in time"),
        (None, "`az` is not installed", "az is not installed"),
    ];
    for (exit, text, want) in cases {
        assert_eq!(failure_reason(&query, exit, text), want, "{text}");
    }
}
