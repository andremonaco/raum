use super::*;
use serde_json::json;

use crate::doppel::duty::work::{self, Material, wants_step};
use crate::doppel::model::Ledger;

const NOW: u64 = 1_796_385_600_000; // 4 Dec 2026, 12:00 UTC
const HOUR: u64 = 60 * 60 * 1000;

fn pr(number: u64, title: &str, checks: Checks) -> UpdatePr {
    UpdatePr {
        number,
        title: title.into(),
        head_sha: format!("{number:040}"),
        created_ms: NOW - 2 * HOUR,
        mergeable: true,
        checks,
        ..UpdatePr::default()
    }
}

fn conflicting(number: u64, title: &str) -> UpdatePr {
    UpdatePr {
        created_ms: NOW - 3 * DAY_MS,
        mergeable: false,
        conflicting: true,
        ..pr(number, title, Checks::Green)
    }
}

fn alert(number: u64, package: &str, severity: &str, patched: &str) -> AlertRow {
    AlertRow {
        number,
        severity: severity.into(),
        package: package.into(),
        ghsa: format!("GHSA-aaaa-bbbb-{number:04}"),
        patched: patched.into(),
        state: "open".into(),
        ..AlertRow::default()
    }
}

fn none(_: &str) -> bool {
    false
}

fn not_by_raum(_: &UpdatePr) -> bool {
    false
}

/// A duty as the store hands it back.
fn stored(new: NewDuty) -> Duty {
    Duty {
        id: "d1".into(),
        kind: new.kind,
        subject: new.subject,
        title: new.title,
        state: new.state,
        next_actor: new.next_actor,
        step: new.step,
        result: new.result,
        anchor: new.anchor,
        run_cap: new.run_cap,
        created_at_ms: NOW,
        detail: new.detail,
        ..Duty::default()
    }
}

/// A project as doppel first met one: three critical alerts in one package
/// with a green pull request, alerts with a fix and no pull request, and
/// one with no fix.
fn first_day() -> Members {
    collect(
        &[pr(20, "Bump next from 16.2.6 to 16.4.5", Checks::Green)],
        &[
            alert(187, "next", "critical", "16.4.1"),
            alert(185, "next", "critical", "16.4.1"),
            alert(161, "next", "critical", "16.3.6"),
            alert(176, "handlebars", "critical", "4.7.10"),
            alert(245, "cross-spawn", "high", "7.1.0"),
            alert(300, "zod", "high", "4.6.6"),
            alert(244, "tar", "high", ""),
            alert(900, "lodash", "medium", "4.17.21"),
        ],
        none,
        not_by_raum,
        NOW,
    )
}

/// The message a run wrote for [`first_day`].
const WRITTEN: &str = "Merge #20 first: it moves next to 16.4.5 and closes three critical \
                       alerts, and its checks pass.\nThree more packages have a fix but no pull \
                       request (handlebars is critical). Choose Fix in a worktree and I update \
                       them in one go. tar has no fix yet, so there is nothing to do there.";

fn written(duty: &mut Duty, message: &str, at: u64) -> Result<Vec<Tell>, String> {
    work::apply_answer(duty, &json!({ "message": message }), &Material::Batch, at)
}

#[test]
fn a_project_s_routine_updates_are_one_duty_whose_message_a_run_writes() {
    let members = first_day();
    assert_eq!(members.merge.len(), 1);
    assert!(members.merge[0].critical);
    // Critical first; a lower severity never joins.
    let fix: Vec<&str> = members.fix.iter().map(|a| a.package.as_str()).collect();
    assert_eq!(fix, ["handlebars", "cross-spawn", "zod"]);
    assert_eq!(members.waiting[0].package, "tar");

    let mut duty = stored(opens(members, NOW).unwrap());
    // Code wrote no sentence for the developer: it asks for the step.
    assert_eq!(duty.result, None);
    assert!(wants_step(&duty, NOW));
    // It follows every alert in it, and the Dependabot report.
    assert!(work::covers(&duty, "security_alerts:176", ""));
    assert!(work::covers(&duty, "security_alerts:244", ""));
    assert!(work::covers(&duty, "dependabot_prs:open", ""));
    assert!(!work::covers(
        &duty,
        "security_alerts:lower",
        "92 further alerts"
    ));

    // The step has no tools and is shown only what code listed.
    let job = work::job(&duty, "", &Material::Batch, NOW).unwrap();
    assert!(job.tool_less);
    assert!(
        job.prompt
            .contains("- #20: next to 16.4.5; clears a critical alert\n")
    );
    assert!(
        job.prompt
            .contains("- critical: handlebars, fixed in 4.7.10 (1 alert)\n")
    );
    assert!(job.prompt.contains("- high: tar (1 alert)\n"));
    assert!(
        job.prompt
            .contains("\"Fix in a worktree\" in this message's menu")
    );
    assert!(!job.prompt.contains("GHSA"), "no advisory id to copy");
    assert!(!job.prompt.contains("lodash"));
    assert_eq!(job.schema["required"], json!(["message"]));

    // Its message is what the developer reads, as it wrote it.
    let tells = written(&mut duty, WRITTEN, NOW).unwrap();
    assert_eq!(tells.len(), 1);
    assert_eq!(tells[0].text, WRITTEN);
    assert_eq!(
        (duty.state, duty.next_actor),
        (DutyState::Waiting, Actor::Developer)
    );
    assert!(!wants_step(&duty, NOW));
    assert_eq!(
        actions(&duty),
        [ACTION_FIX, ACTION_INVESTIGATE, ACTION_CHOOSE, ACTION_HOLD]
    );
}

#[test]
fn a_message_that_names_a_pull_request_outside_the_batch_is_refused() {
    let mut duty = stored(opens(first_day(), NOW).unwrap());
    let refused = written(&mut duty, "Merge #20 and #99 today.", NOW);
    assert_eq!(
        refused.unwrap_err(),
        "the message names #99, which is not among these updates"
    );
    assert!(written(&mut duty, "  ", NOW).is_err());
    // Nothing was said, and the step is still owed.
    assert!(wants_step(&duty, NOW));
}

#[test]
fn the_highest_fixed_version_of_a_package_s_alerts_is_named() {
    let members = collect(
        &[],
        &[
            alert(1, "next", "high", "16.3.6"),
            alert(2, "next", "critical", "16.10.1"),
            alert(3, "next", "high", "16.4.1"),
        ],
        none,
        not_by_raum,
        NOW,
    );
    assert_eq!(members.fix.len(), 1);
    assert_eq!(members.fix[0].patched, "16.10.1");
    assert_eq!(members.fix[0].severity, "critical");
    assert_eq!(members.fix[0].numbers, [1, 2, 3]);
    assert!(shown(&members, &[]).contains("- critical: next, fixed in 16.10.1 (3 alerts)\n"));
}

#[test]
fn conflicting_pull_requests_are_one_group_not_one_message_each() {
    let prs: Vec<UpdatePr> = (41..=49)
        .map(|n| conflicting(n, &format!("Bump pkg{n} from 1.0.0 to 1.0.1")))
        .collect();
    let members = collect(&prs, &[], none, not_by_raum, NOW);
    assert_eq!(members.rebase.len(), 9);
    let duty = stored(opens(members, NOW).unwrap());
    let job = work::job(&duty, "", &Material::Batch, NOW).unwrap();
    assert!(job.prompt.contains("\"@dependabot rebase\""));
    assert!(job.prompt.contains("- #49: pkg49 to 1.0.1\n"));
    // Nothing a fix could do: only Hold is offered.
    assert_eq!(actions(&duty), [ACTION_HOLD]);
}

#[test]
fn what_has_its_own_duty_or_is_not_ready_stays_out() {
    let prs = [
        // Red: its own duty, with a model's step.
        pr(1, "Bump serde from 1.0.1 to 1.0.2", Checks::Red),
        // A major update: its own duty.
        pr(2, "Bump tokio from 1.0.0 to 2.0.0", Checks::Green),
        // Green and plain, no alert: left to auto-merge or the developer.
        pr(3, "Bump log from 0.4.20 to 0.4.21", Checks::Green),
        // Clears an alert, but its checks still run.
        pr(4, "Bump zod from 4.4.3 to 4.6.6", Checks::Pending),
        // Clears an alert, and raum merges it itself.
        pr(5, "Bump sharp from 0.35.3 to 0.35.5", Checks::Green),
    ];
    let alerts = [
        alert(10, "serde", "high", "1.0.2"),
        alert(11, "zod", "high", "4.6.6"),
        alert(12, "sharp", "high", "0.35.5"),
    ];
    let members = collect(
        &prs,
        &alerts,
        |subject| subject == "update:serde",
        |pr| pr.number == 5,
        NOW,
    );
    // An alert with a pull request on its way is not "no pull request".
    assert!(members.is_empty(), "{members:?}");
    assert!(opens(members, NOW).is_none());
}

fn with_fix(mut members: Members, package: &str, severity: &str) -> Members {
    members.fix.push(BatchAlert {
        package: package.into(),
        severity: severity.into(),
        patched: "9.9.9".into(),
        numbers: vec![400],
        ..BatchAlert::default()
    });
    members
}

#[test]
fn it_asks_for_a_new_message_only_for_something_new_and_at_most_once_a_day() {
    let mut duty = stored(opens(first_day(), NOW).unwrap());
    written(&mut duty, WRITTEN, NOW).unwrap();
    // The same lists a beat later: nothing is asked, the message stands.
    advance(&mut duty, first_day(), NOW + HOUR);
    assert!(!wants_step(&duty, NOW + HOUR));
    assert_eq!(
        duty.result.as_deref(),
        Some(WRITTEN.replace('\n', " ").as_str())
    );
    // A new high alert an hour later: no message yet, and the old one no
    // longer stands as its line.
    let more = with_fix(first_day(), "vite", "high");
    advance(&mut duty, more.clone(), NOW + 2 * HOUR);
    assert!(!wants_step(&duty, NOW + 2 * HOUR));
    assert_eq!(duty.result, None);
    // A day after it last spoke, the step is asked once, with a fresh
    // share of runs, and told what is new.
    duty.runs = 3;
    advance(&mut duty, more.clone(), NOW + RETELL_MS);
    assert!(wants_step(&duty, NOW + RETELL_MS));
    assert_eq!(duty.runs, 0);
    let job = work::job(&duty, "", &Material::Batch, NOW).unwrap();
    assert!(
        job.prompt
            .contains("vite, fixed in 9.9.9 (1 alert) (new since the last message)")
    );
    assert!(
        !job.prompt
            .contains("handlebars, fixed in 4.7.10 (1 alert) (new")
    );
    written(&mut duty, "vite has a fix now too.", NOW + RETELL_MS).unwrap();
    advance(&mut duty, more.clone(), NOW + RETELL_MS + HOUR);
    assert!(!wants_step(&duty, NOW + RETELL_MS + HOUR));
    // A new critical alert does not wait for the day.
    let critical = with_fix(more, "undici", "critical");
    advance(&mut duty, critical.clone(), NOW + RETELL_MS + 2 * HOUR);
    assert!(wants_step(&duty, NOW + RETELL_MS + 2 * HOUR));
    written(&mut duty, "undici is critical.", NOW + RETELL_MS + 2 * HOUR).unwrap();
    // Something leaving it is never news.
    let mut less = critical;
    less.merge.clear();
    advance(&mut duty, less, NOW + 3 * RETELL_MS);
    assert!(!wants_step(&duty, NOW + 3 * RETELL_MS));
}

#[test]
fn a_step_that_gave_up_is_not_asked_again_until_something_else_is_new() {
    let mut duty = stored(opens(first_day(), NOW).unwrap());
    // Three failed tries: the gate blocked it on the developer.
    duty.attempts = 3;
    duty.state = DutyState::Blocked;
    duty.next_actor = Actor::Developer;
    advance(&mut duty, first_day(), NOW + HOUR);
    assert_eq!(duty.state, DutyState::Blocked);
    assert_eq!(duty.attempts, 3);
    assert!(!wants_step(&duty, NOW + HOUR));
    advance(
        &mut duty,
        with_fix(first_day(), "vite", "high"),
        NOW + 2 * HOUR,
    );
    assert!(wants_step(&duty, NOW + 2 * HOUR));
    assert_eq!(duty.attempts, 0);
}

#[test]
fn held_it_stays_quiet_until_something_new_joins() {
    let mut duty = stored(opens(first_day(), NOW).unwrap());
    written(&mut duty, WRITTEN, NOW).unwrap();
    hold(&mut duty);
    assert_eq!(duty.next_actor, Actor::Outside);
    assert_eq!(
        duty.result.as_deref(),
        Some("On hold until something new comes up.")
    );
    advance(&mut duty, first_day(), NOW + 3 * RETELL_MS);
    assert_eq!(duty.step, STEP_HELD);
    assert!(!wants_step(&duty, NOW + 3 * RETELL_MS));
    let mut more = first_day();
    more.rebase.push(BatchPr {
        number: 31,
        ..BatchPr::default()
    });
    advance(&mut duty, more, NOW + 4 * RETELL_MS);
    assert!(wants_step(&duty, NOW + 4 * RETELL_MS));
}

#[test]
fn alerts_without_a_fix_wait_on_others_and_say_nothing() {
    let members = collect(
        &[],
        &[alert(244, "tar", "high", "")],
        none,
        not_by_raum,
        NOW,
    );
    let mut duty = stored(opens(members, NOW).unwrap());
    assert_eq!(
        (duty.state, duty.next_actor),
        (DutyState::Waiting, Actor::Outside)
    );
    assert!(!wants_step(&duty, NOW));
    assert!(work::job(&duty, "", &Material::Batch, NOW).is_none());
    // The alert is closed: the duty is done, without a word.
    advance(&mut duty, Members::default(), NOW + HOUR);
    assert_eq!(duty.state, DutyState::Done);
    assert!(actions(&duty).is_empty());
}

#[test]
fn its_fix_updates_every_alert_in_one_pull_request() {
    let duty = stored(opens(first_day(), NOW).unwrap());
    assert!(wants_fix(&duty));
    let ledger = Ledger::default();
    let card = work::card_from(
        &duty,
        &CardInput {
            ledger: &ledger,
            default_branch: "main",
            cleanup: 0,
        },
    )
    .unwrap();
    assert_eq!(card.title, "Update 3 packages past their security alerts");
    assert!(
        card.prompt
            .contains("- critical: handlebars (GHSA-aaaa-bbbb-0176), fixed in 4.7.10")
    );
    assert!(
        card.prompt
            .contains("- high: zod (GHSA-aaaa-bbbb-0300), fixed in 4.6.6")
    );
    assert!(card.prompt.contains("open one pull request against main"));
    // The merge and the alert without a fix are not the fix's work.
    assert!(!card.prompt.contains("next"));
    assert!(!card.prompt.contains("tar"));
    assert_eq!(card.sources[0], SUBJECT);
    assert!(card.sources.contains(&"security_alerts:176".to_string()));
    // Code-made from checked names and versions: not outside input.
    assert!(!card.outside_input);
}

#[test]
fn the_developer_chooses_which_packages_its_fix_updates() {
    let mut duty = stored(opens(first_day(), NOW).unwrap());
    let choices = fix_choices(&duty);
    assert_eq!(choices.len(), 3);
    assert!(choices.iter().all(|c| !c.left_out));
    let zod = choices.iter().find(|c| c.package == "zod").unwrap();
    assert_eq!((zod.to.as_str(), zod.severity.as_str()), ("4.6.6", "high"));

    // Left out: the fix no longer updates it, and its alert is not the
    // card's.
    assert_eq!(choose(&mut duty, "zod"), Some(true));
    assert!(
        fix_choices(&duty)
            .iter()
            .any(|c| c.package == "zod" && c.left_out)
    );
    let ledger = Ledger::default();
    let input = CardInput {
        ledger: &ledger,
        default_branch: "main",
        cleanup: 0,
    };
    let card = work::card_from(&duty, &input).unwrap();
    assert_eq!(card.title, "Update 2 packages past their security alerts");
    assert!(!card.prompt.contains("zod"));
    assert!(!card.sources.contains(&"security_alerts:300".to_string()));
    // Taken back in.
    assert_eq!(choose(&mut duty, "zod"), Some(false));
    assert!(
        work::card_from(&duty, &input)
            .unwrap()
            .prompt
            .contains("zod")
    );
    // A package that is not among them changes nothing.
    assert_eq!(choose(&mut duty, "left-pad"), None);

    // Every package left out: no fix, by a click or on its own; the choice
    // stays so they can be taken back in.
    for package in fix_choices(&duty).into_iter().map(|c| c.package) {
        assert_eq!(choose(&mut duty, &package), Some(true));
    }
    assert!(!wants_fix(&duty));
    assert!(work::card_from(&duty, &input).is_err());
    assert_eq!(actions(&duty), [ACTION_CHOOSE, ACTION_HOLD]);
}

#[test]
fn a_reply_that_calls_it_wrong_starts_no_model_step() {
    use crate::doppel::effects::VerdictKind;
    let mut duty = stored(opens(first_day(), NOW).unwrap());
    written(&mut duty, WRITTEN, NOW).unwrap();
    assert!(work::apply_reply(
        &mut duty,
        VerdictKind::Wrong,
        Some("tar is fine"),
        NOW
    ));
    assert!(!wants_step(&duty, NOW));
    assert_eq!(duty.next_actor, Actor::Developer);
}
