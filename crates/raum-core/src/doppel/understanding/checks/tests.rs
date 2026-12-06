use std::collections::BTreeMap;

use super::*;
use crate::doppel::knowledge::Probe;
use crate::doppel::ledger::LedgerLimits;
use crate::doppel::model::{DoppelOp, DoppelOps};
use crate::doppel::understanding::{Cite, EntryDraft, Part, parse_slot};

const NOW: u64 = 1_796_385_600_000;
const DAY: u64 = 24 * 60 * 60 * 1000;

fn file_cite(line: u32) -> Cite {
    Cite::File {
        path: "infra/main.bicep".into(),
        line,
        quote: "name: 'web-ai'".into(),
        blob: "b1".into(),
    }
}

fn scope(values: &[(&str, &str)]) -> BTreeMap<String, ScopeValue> {
    values
        .iter()
        .map(|(k, v)| {
            (
                (*k).to_string(),
                ScopeValue {
                    value: (*v).to_string(),
                    from: ScopeFrom::File {
                        path: "infra/main.bicep".into(),
                        line: 5,
                    },
                },
            )
        })
        .collect()
}

/// A part entry of `provider:name` with `values`, noted by `origin`.
fn add_part(
    ledger: &mut Ledger,
    provider: &str,
    name: &str,
    values: &[(&str, &str)],
    origin: Origin,
    cites: Vec<Cite>,
) -> String {
    let slot = match provider {
        "app_insights" | "sentry" => "observe.monitoring",
        _ => "deploy.targets",
    };
    ledger
        .understanding
        .add(
            EntryDraft {
                slot: parse_slot(slot).unwrap(),
                text: format!("Runs as {name}"),
                absent: false,
                cites,
                part: Some(Part {
                    provider: provider.into(),
                    name: name.into(),
                    scope: scope(values),
                    deployed: Some(true),
                }),
            },
            origin,
            NOW,
        )
        .unwrap()
}

/// A ledger whose study converged.
fn converged() -> Ledger {
    let mut l = Ledger::default();
    l.understanding.round.converged_ms = NOW;
    l
}

fn model_part(l: &mut Ledger, provider: &str, name: &str, values: &[(&str, &str)]) -> String {
    add_part(
        l,
        provider,
        name,
        values,
        Origin::ModelFromProject,
        vec![file_cite(4)],
    )
}

/// Sample values per provider: every template filled passes the read-only
/// test on its own.
#[test]
fn every_status_check_template_passes_validate_probe() {
    let samples: &[(&str, &[(&str, &str)])] = &[
        ("fly", &[]),
        ("kubernetes", &[("namespace", "prod")]),
        ("azure_web_app", &[("resource_group", "rg-shop")]),
        ("azure_functions", &[("resource_group", "rg-shop")]),
        ("azure_container_app", &[("resource_group", "rg-shop")]),
        ("heroku", &[]),
        ("cloudflare_workers", &[]),
        ("vercel", &[]),
        ("url", &[("path", "/health")]),
    ];
    assert_eq!(samples.len(), STATUS_CHECKS.len());
    for (provider, values) in samples {
        let mut l = Ledger::default();
        let name = if *provider == "url" {
            "shop.example.com"
        } else {
            "web-ai"
        };
        let id = model_part(&mut l, provider, name, values);
        let entry = l.understanding.entry(&id).unwrap();
        let (command, label) =
            status_check(entry).unwrap_or_else(|| panic!("{provider}: no check built"));
        assert!(validate_probe(&command).is_ok(), "{provider}: {command}");
        assert!(!label.contains('{'), "{label}");
    }
    // A root path works too.
    let mut l = Ledger::default();
    let id = model_part(&mut l, "url", "shop.example.com", &[("path", "/")]);
    assert_eq!(
        status_check(l.understanding.entry(&id).unwrap()).unwrap().0,
        "curl -fsS -m 5 https://shop.example.com/"
    );
}

/// The four CLIs not installed here, pinned to what their reference pages
/// document (checked 2026-12-04): `fly status -a <app>` (one-shot unless
/// `--watch`), `heroku ps -a <app>`, `wrangler deployments list --name
/// <worker>`, `vercel list [project]` (the `ls` alias is not documented).
/// A watching form is never built and never passes the read-only test.
#[test]
fn vendor_status_checks_use_their_documented_flags() {
    let expected = [
        ("fly", "fly status -a web-ai"),
        ("heroku", "heroku ps -a web-ai"),
        (
            "cloudflare_workers",
            "wrangler deployments list --name web-ai",
        ),
        ("vercel", "vercel list web-ai"),
    ];
    for (provider, command) in expected {
        let mut l = Ledger::default();
        let id = model_part(&mut l, provider, "web-ai", &[]);
        let (built, _) = status_check(l.understanding.entry(&id).unwrap()).unwrap();
        assert_eq!(built, command, "{provider}");
        assert!(validate_probe(&built).is_ok(), "{built}");
    }
    assert!(validate_probe("fly status -a web-ai --watch").is_err());
}

#[test]
fn every_lookup_passes_validate_probe() {
    for rule in LOOKUPS {
        let command = LOOKUP_COMMAND
            .replace("{name}", "web-ai")
            .replace("{type}", rule.resource_type);
        assert!(validate_probe(&command).is_ok(), "{command}");
    }
    // The lookup a web app without a resource group gets.
    let mut l = converged();
    let id = model_part(&mut l, "azure_web_app", "web-ai", &[]);
    let (key, command, then, _) = lookup_for(l.understanding.entry(&id).unwrap()).unwrap();
    assert_eq!(key, "resource_group");
    assert_eq!(
        command,
        "az resource list --name web-ai --resource-type Microsoft.Web/sites --query \
         [].resourceGroup -o tsv"
    );
    assert_eq!(
        then,
        "az webapp show --name web-ai --resource-group <resource group> --query state -o tsv"
    );
}

#[test]
fn no_check_is_built_from_a_value_outside_the_charset() {
    let mut l = Ledger::default();
    let id = model_part(&mut l, "kubernetes", "web", &[("namespace", "prod")]);
    // A value that got in some other way than `add` (which drops it).
    let entry = l
        .understanding
        .entries
        .iter_mut()
        .find(|e| e.id == id)
        .unwrap();
    entry.part.as_mut().unwrap().scope = scope(&[("namespace", "prod --kubeconfig x")]);
    assert_eq!(status_check(entry), None);
    entry.part.as_mut().unwrap().scope = scope(&[("namespace", "prod")]);
    entry.part.as_mut().unwrap().name = "web;rm".into();
    assert_eq!(status_check(entry), None);
    // A path that is not one.
    let mut l = Ledger::default();
    let id = model_part(
        &mut l,
        "url",
        "shop.example.com",
        &[("path", "//evil.example")],
    );
    assert_eq!(status_check(l.understanding.entry(&id).unwrap()), None);
    assert!(!scope_ok("path", "health") && scope_ok("path", "/health/live"));
}

#[test]
fn no_check_for_an_unverified_part_or_an_outside_origin() {
    let chat = || {
        vec![Cite::Chat {
            harness: "Codex".into(),
            at_ms: NOW,
        }]
    };
    let mut l = converged();
    add_part(
        &mut l,
        "fly",
        "from-chat",
        &[],
        Origin::ModelFromProject,
        chat(),
    );
    add_part(
        &mut l,
        "fly",
        "from-issue",
        &[],
        Origin::ModelFromOutsideText,
        vec![file_cite(4)],
    );
    let stale = model_part(&mut l, "fly", "stale-one", &[]);
    l.understanding
        .entries
        .iter_mut()
        .find(|e| e.id == stale)
        .unwrap()
        .stale = true;
    assert!(wanted_checks(&l, NOW).is_empty());
    assert_eq!(open_check_question(&mut l, false, NOW), None);
    // From the developer's own words it may.
    let id = add_part(
        &mut l,
        "fly",
        "shop-web",
        &[],
        Origin::DeveloperTyped,
        vec![Cite::Message { seq: 4 }],
    );
    let wanted = wanted_checks(&l, NOW);
    // Its status check, and counting its errors (plan 60 P6.10); none for
    // the three parts above.
    assert_eq!(wanted.len(), 2);
    assert!(wanted.iter().all(|w| w.part == id));
    assert_eq!(wanted[0].command, "fly status -a shop-web");
    assert_eq!(
        (wanted[1].kind, wanted[1].command.as_str()),
        (CheckKind::Errors, "fly logs --no-tail -a shop-web")
    );
}

fn ledger_with_question() -> (Ledger, CheckQuestion) {
    let mut l = converged();
    model_part(&mut l, "fly", "shop-web", &[]);
    model_part(&mut l, "kubernetes", "api", &[("namespace", "prod")]);
    model_part(&mut l, "azure_web_app", "web-ai", &[]);
    let q = open_check_question(&mut l, false, NOW).expect("a question");
    (l, q)
}

#[test]
fn a_lookup_runs_once_and_keeps_only_one_valid_line() {
    let (mut l, q) = ledger_with_question();
    let lookup_key = q
        .items
        .iter()
        .find(|i| i.kind == CheckKind::LookupThenStatus)
        .unwrap()
        .key
        .clone();
    assert!(lookups_due(&l).is_empty(), "not before the click");
    answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW).unwrap();
    let due = lookups_due(&l);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, lookup_key);

    // Bad output: nothing kept, the reason for the sight.
    for (output, reason) in [
        ("", "returned 0 results"),
        ("rg-a\nrg-b\n", "returned several results"),
        ("rg a\n", "something I cannot use"),
    ] {
        let mut l = l.clone();
        assert!(finish_lookup(&mut l, &lookup_key, Some(0), output, NOW).is_err());
        let lookup = &l.understanding.lookups[0];
        assert!(
            lookup.failed.as_deref().unwrap().contains(reason),
            "{output:?}"
        );
        assert!(lookups_due(&l).is_empty(), "runs once");
        assert!(
            !l.knowledge
                .probes
                .iter()
                .any(|p| p.command.contains("rg a"))
        );
        let part = l
            .understanding
            .entries
            .iter()
            .find(|e| e.id == lookup.part)
            .unwrap();
        assert!(
            !part
                .part
                .as_ref()
                .unwrap()
                .scope
                .contains_key("resource_group")
        );
    }

    // One good line: the scope value and the allowed check of this set.
    finish_lookup(&mut l, &lookup_key, Some(0), "rg-shop\n", NOW).unwrap();
    assert!(lookups_due(&l).is_empty());
    let probe = l
        .knowledge
        .probes
        .iter()
        .find(|p| p.command.starts_with("az webapp show"))
        .unwrap();
    assert_eq!(
        probe.command,
        "az webapp show --name web-ai --resource-group rg-shop --query state -o tsv"
    );
    assert_eq!(probe.status, ProbeStatus::Allowed);
    assert_eq!(probe.set.as_deref(), Some(q.id.as_str()));
    let entry = l
        .understanding
        .entries
        .iter()
        .find(|e| e.part.as_ref().is_some_and(|p| p.name == "web-ai"))
        .unwrap();
    let value = &entry.part.as_ref().unwrap().scope["resource_group"];
    assert_eq!(value.value, "rg-shop");
    assert_eq!(value.from, ScopeFrom::Lookup { at_ms: NOW });
}

#[test]
fn allowing_the_set_checks_each_command_again() {
    let (mut l, q) = ledger_with_question();
    // Edited in the stored ledger between asking and the click.
    let key = q.items[0].key.clone();
    l.knowledge
        .probes
        .iter_mut()
        .find(|p| p.id == key)
        .unwrap()
        .command = "kubectl delete pod web".into();
    let out = answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW).unwrap();
    assert_eq!(out.refused, 1);
    let edited = l.knowledge.probes.iter().find(|p| p.id == key).unwrap();
    assert_eq!(edited.status, ProbeStatus::Denied);
    // Two checks, and error counts for the two parts code reads errors
    // from (plan 60 P6.10), each built and checked again.
    assert_eq!(out.allowed, 4);
    assert_eq!(l.knowledge.allowed_targets().count(), 2);
    assert_eq!(
        out.line,
        "Allowed 4 checks. 1 no longer passed the read-only test."
    );
    assert!(l.understanding.question.is_none());
    assert_eq!(l.understanding.last_question_ms, NOW);
}

#[test]
fn left_out_items_are_denied_and_the_rest_allowed() {
    let (mut l, q) = ledger_with_question();
    let out_key = q.items[1].key.clone();
    let change = leave_out(&mut l, &q.id, &out_key).unwrap();
    assert_eq!(change.target, out_key);
    assert!(change.before.unwrap()["leftOut"] == false);
    assert!(change.after.unwrap()["leftOut"] == true);
    let out = answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW).unwrap();
    // Two checks and the two parts' error counts (plan 60 P6.10).
    assert_eq!((out.allowed, out.left_out, out.refused), (4, 1, 0));
    assert_eq!(out.line, "Allowed 4 checks and left out 1.");
    assert_eq!(l.knowledge.allowed_targets().count(), 2);
    let left = l.knowledge.probes.iter().find(|p| p.id == out_key).unwrap();
    assert_eq!(left.status, ProbeStatus::Denied);
    assert_eq!(l.knowledge.allowed_probes().count(), 1);
    assert_eq!(lookups_due(&l).len(), 1);
    // Denied stays denied: the next question does not ask again.
    l.understanding.last_question_ms = NOW - 8 * DAY;
    assert_eq!(open_check_question(&mut l, false, NOW), None);
}

#[test]
fn not_these_denies_every_item() {
    let (mut l, q) = ledger_with_question();
    let out = answer_checks(&mut l, &q.id, CheckAnswer::NotThese, NOW).unwrap();
    assert_eq!(out.line, "I will not run these checks.");
    assert!(
        l.knowledge
            .probes
            .iter()
            .all(|p| p.status == ProbeStatus::Denied)
    );
    assert!(l.understanding.lookups.iter().all(Lookup::denied));
    assert!(lookups_due(&l).is_empty());
    l.understanding.last_question_ms = NOW - 8 * DAY;
    assert_eq!(open_check_question(&mut l, false, NOW + 8 * DAY), None);
}

#[test]
fn a_stale_question_id_is_refused() {
    let (mut l, q) = ledger_with_question();
    assert_eq!(
        answer_checks(&mut l, "qold", CheckAnswer::Allow, NOW),
        Err(Refusal::NotFound)
    );
    assert_eq!(
        leave_out(&mut l, "qold", &q.items[0].key).map(|_| ()),
        Err(Refusal::NotFound)
    );
    assert!(l.understanding.question.is_some());
    answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW).unwrap();
    assert_eq!(
        answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW),
        Err(Refusal::NotFound),
        "answered once"
    );
}

#[test]
fn a_set_counts_once_toward_the_observe_offer() {
    use crate::config::DoppelConfig;
    use crate::doppel::trust::{Capability, permission_offers};
    let (mut l, q) = ledger_with_question();
    answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW).unwrap();
    assert_eq!(l.knowledge.allowed_probes().count(), 2);
    let cfg = DoppelConfig::default();
    assert!(
        !permission_offers(&l, &cfg)
            .iter()
            .any(|o| o.capability == Capability::Observe)
    );
    // Two more checks allowed one by one: three approvals.
    for n in 0..2 {
        l.knowledge.probes.push(Probe {
            id: format!("single{n}"),
            command: format!("fly status -a other{n}"),
            status: ProbeStatus::Allowed,
            ..Probe::default()
        });
    }
    let offers = permission_offers(&l, &cfg);
    let observe = offers
        .iter()
        .find(|o| o.capability == Capability::Observe)
        .unwrap();
    assert_eq!(observe.times, 3);
}

#[test]
fn no_model_op_allows_a_check() {
    let names = [
        "add", "escalate", "resolve", "snooze", "know", "forget", "probe", "rule", "unrule",
        "lesson", "focus", "entry", "absent", "ask", "dismiss", "note", "allow", "answer",
    ];
    for ready in [false, true] {
        let (mut l, q) = ledger_with_question();
        if ready {
            l.understanding.overview.shown_ms = NOW;
        }
        let ops = DoppelOps {
            ops: names
                .iter()
                .map(|name| DoppelOp {
                    op: (*name).into(),
                    id: Some(q.items[0].key.clone()),
                    prompt: Some("fly status -a shop-web".into()),
                    title: Some(q.id.clone()),
                    note: Some("allow".into()),
                    ..DoppelOp::default()
                })
                .collect(),
            ..DoppelOps::default()
        };
        l.apply_ops(
            &ops,
            LedgerLimits {
                allow_lessons: true,
                ..LedgerLimits::default()
            },
            NOW,
        );
        // The effect functions of the chat take back, never allow.
        let _ = leave_out(&mut l, &q.id, &q.items[1].key);
        let part = q.items[0].part.clone();
        let _ = l.wrong_entry(&part, Origin::DeveloperClick, NOW);
        let _ = l.understanding.note_from_owner(
            "deploy.targets",
            "It runs on Fly as shop-web",
            None,
            7,
            NOW,
        );
        assert_eq!(l.knowledge.allowed_probes().count(), 0, "ready: {ready}");
        assert!(lookups_due(&l).is_empty());
    }
}

#[test]
fn a_look_probe_waits_for_the_overview_then_joins_the_next_question() {
    let probe = DoppelOps {
        ops: vec![DoppelOp {
            op: "probe".into(),
            prompt: Some("kubectl get pods -n prod".into()),
            note: Some("are the pods up".into()),
            ..DoppelOp::default()
        }],
        ..DoppelOps::default()
    };
    let mut l = converged();
    let r = l.apply_ops(&probe, LedgerLimits::default(), NOW);
    assert_eq!(r.outcomes[0].result, Err(Refusal::NotHere));
    assert!(l.knowledge.probes.is_empty());

    l.understanding.overview.shown_ms = NOW;
    l.apply_ops(&probe, LedgerLimits::default(), NOW);
    let stored = &l.knowledge.probes[0];
    assert_eq!(
        (stored.status, stored.set.as_deref()),
        (ProbeStatus::Proposed, None)
    );
    let q = open_check_question(&mut l, false, NOW).unwrap();
    assert_eq!(q.items.len(), 1);
    assert_eq!(q.items[0].command, "kubectl get pods -n prod");
    assert_eq!(q.items[0].label, "are the pods up");
    assert_eq!(l.knowledge.probes[0].set.as_deref(), Some(q.id.as_str()));
}

#[test]
fn one_open_question_and_later_ones_at_most_weekly() {
    let mut l = Ledger::default();
    model_part(&mut l, "fly", "shop-web", &[]);
    assert_eq!(
        open_check_question(&mut l, false, NOW),
        None,
        "not before the study converged"
    );
    l.understanding.round.converged_ms = NOW;
    let q = open_check_question(&mut l, false, NOW).unwrap();
    assert!(q.first);
    model_part(&mut l, "heroku", "shop-api", &[]);
    assert_eq!(open_check_question(&mut l, false, NOW), None, "one open");
    answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW).unwrap();
    assert_eq!(
        open_check_question(&mut l, false, NOW + DAY),
        None,
        "weekly"
    );
    let next = open_check_question(&mut l, false, NOW + UPDATE_QUESTION_GAP_MS).unwrap();
    assert!(!next.first);
    assert_eq!(next.items.len(), 1);
    assert_eq!(next.items[0].command, "heroku ps -a shop-api");
}

#[test]
fn observe_off_opens_no_question() {
    let mut l = converged();
    model_part(&mut l, "fly", "shop-web", &[]);
    assert_eq!(open_check_question(&mut l, true, NOW), None);
    assert!(l.knowledge.probes.is_empty() && l.understanding.lookups.is_empty());
}

#[test]
fn a_wrong_part_drops_its_open_items_pauses_its_checks_and_restore_unpauses_only_those() {
    let (mut l, q) = ledger_with_question();
    answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW).unwrap();
    let fly = q
        .items
        .iter()
        .find(|i| i.command.starts_with("fly"))
        .unwrap();
    // A check paused for another reason stays paused.
    let kube = q
        .items
        .iter()
        .find(|i| i.command.starts_with("kubectl"))
        .unwrap();
    l.knowledge
        .probes
        .iter_mut()
        .find(|p| p.id == kube.key)
        .unwrap()
        .paused = Some("reads log lines".into());
    // A second question holds a new part of the same entry? No: a new part.
    model_part(&mut l, "heroku", "shop-api", &[]);
    let q2 = open_check_question(&mut l, false, NOW + UPDATE_QUESTION_GAP_MS).unwrap();
    let heroku = q2.items[0].clone();

    let entry = l.understanding.entry(&fly.part).cloned().unwrap();
    let change = l
        .wrong_entry(&fly.part, Origin::DeveloperClick, NOW)
        .unwrap();
    assert!(change.after.is_none());
    let fly_probe = l.knowledge.probes.iter().find(|p| p.id == fly.key).unwrap();
    assert_eq!(fly_probe.paused.as_deref(), Some(PART_WRONG_PAUSED));
    assert_eq!(fly_probe.status, ProbeStatus::Allowed, "still listed");
    assert!(l.knowledge.runnable_probes().all(|p| p.id != fly.key));

    let heroku_entry = l.understanding.entry(&heroku.part).cloned().unwrap();
    l.wrong_entry(&heroku.part, Origin::DeveloperClick, NOW)
        .unwrap();
    assert!(l.understanding.question.is_none(), "its only item left");
    assert!(
        !l.knowledge.probes.iter().any(|p| p.id == heroku.key),
        "not denied: nothing was asked"
    );

    l.restore_entry(entry, NOW).unwrap();
    let fly_probe = l.knowledge.probes.iter().find(|p| p.id == fly.key).unwrap();
    assert_eq!(fly_probe.paused, None);
    let kube_probe = l
        .knowledge
        .probes
        .iter()
        .find(|p| p.id == kube.key)
        .unwrap();
    assert_eq!(kube_probe.paused.as_deref(), Some("reads log lines"));
    l.restore_entry(heroku_entry, NOW).unwrap();
    assert!(
        l.understanding.question.is_none(),
        "the next question asks again"
    );
    assert_eq!(wanted_checks(&l, NOW).len(), 1);

    // A pending lookup of a wrong part is dropped.
    let (mut l, q) = ledger_with_question();
    let lookup = q
        .items
        .iter()
        .find(|i| i.kind == CheckKind::LookupThenStatus)
        .unwrap();
    answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW).unwrap();
    l.wrong_entry(&lookup.part, Origin::DeveloperClick, NOW)
        .unwrap();
    assert!(l.understanding.lookups.is_empty());
}

#[test]
fn unnote_removes_the_owners_part_and_what_was_built_from_it_without_a_rejection() {
    let mut l = converged();
    let part = Part {
        provider: "fly".into(),
        name: "shop-web".into(),
        ..Part::default()
    };
    let change = l
        .understanding
        .note_from_owner(
            "deploy.targets",
            "It runs on Fly as shop-web",
            Some(part),
            9,
            NOW,
        )
        .unwrap();
    assert!(change.before.is_none());
    let noted = l.understanding.entry(&change.target).cloned().unwrap();
    let q = open_check_question(&mut l, false, NOW).unwrap();
    answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW).unwrap();
    assert_eq!(l.knowledge.runnable_probes().count(), 1);

    let undo = l.unnote_entry(&noted, None, NOW).unwrap();
    assert!(undo.after.is_none());
    assert!(l.understanding.entry(&noted.id).is_none());
    assert!(l.understanding.rejected.is_empty(), "no rejection");
    assert_eq!(l.knowledge.runnable_probes().count(), 0);
    assert_eq!(
        l.knowledge.probes[0].paused.as_deref(),
        Some(PART_WRONG_PAUSED)
    );
    // Gone already: nothing to take back.
    assert_eq!(
        l.unnote_entry(&noted, None, NOW).map(|_| ()),
        Err(Refusal::NotFound)
    );
}

#[test]
fn unnote_after_a_merge_restores_the_entry_and_pauses_only_checks_built_from_the_added_scope() {
    let mut l = converged();
    // The files name the web app but not its resource group.
    let id = model_part(&mut l, "azure_web_app", "web-ai", &[]);
    model_part(&mut l, "fly", "shop-web", &[]);
    let before = l.understanding.entry(&id).cloned().unwrap();
    // The developer gives it in the chat.
    let mut part = before.part.clone().unwrap();
    part.scope = scope(&[("resource_group", "rg-shop")]);
    let change = l
        .understanding
        .note_from_owner(
            "deploy.targets",
            "web-ai is in rg-shop",
            Some(part),
            11,
            NOW,
        )
        .unwrap();
    assert_eq!(change.target, id);
    assert!(change.before.is_some());
    let noted = l.understanding.entry(&id).cloned().unwrap();
    assert_eq!(
        noted.part.as_ref().unwrap().scope["resource_group"].from,
        ScopeFrom::Message { seq: 11 }
    );
    let q = open_check_question(&mut l, false, NOW).unwrap();
    // Status checks, and error counts where a part has them (plan 60
    // P6.10).
    assert!(
        q.items
            .iter()
            .all(|i| matches!(i.kind, CheckKind::Status | CheckKind::Errors)),
        "no lookup needed"
    );
    answer_checks(&mut l, &q.id, CheckAnswer::Allow, NOW).unwrap();
    assert_eq!(l.knowledge.runnable_probes().count(), 2);

    // Undo: the entry is back without the group, and only the check built
    // from it is paused.
    l.unnote_entry(&noted, Some(before.clone()), NOW).unwrap();
    assert_eq!(l.understanding.entry(&id), Some(&before));
    let paused: Vec<&str> = l
        .knowledge
        .probes
        .iter()
        .filter(|p| p.paused.is_some())
        .map(|p| p.command.as_str())
        .collect();
    assert_eq!(
        paused,
        ["az webapp show --name web-ai --resource-group rg-shop --query state -o tsv"]
    );
    assert!(l.understanding.rejected.is_empty());

    // The entry changed since the note: refused.
    let mut l2 = converged();
    let id = model_part(&mut l2, "fly", "shop-web", &[]);
    let noted = l2.understanding.entry(&id).cloned().unwrap();
    l2.understanding.entries[0].text = "changed".into();
    assert_eq!(
        l2.unnote_entry(&noted, None, NOW).map(|_| ()),
        Err(Refusal::WrongState)
    );
}
