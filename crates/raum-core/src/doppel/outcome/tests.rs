use serde_json::json;

use super::testkit::*;
use super::*;
use crate::doppel::Pace;
use crate::doppel::select::{SelectInput, rank_work};
use crate::doppel::situation::{Action, Situation};

const WORKFLOW: &str = include_str!("../../../../../.github/workflows/propose-release.yml");

fn read(text: &str, author: MessageAuthor, projects: &[ProjectRef], now: u64) -> DelegationRead {
    read_delegation(&DelegationInput {
        text,
        author,
        project: projects.first(),
        projects,
        now_ms: now,
        utc_offset_minutes: OFFSET,
    })
}

fn accept(r: DelegationRead) -> DelegationTerms {
    match r {
        DelegationRead::Accept(terms) => terms,
        other => panic!("not accepted: {other:?}"),
    }
}

fn texts(r: &Reconciled) -> Vec<&str> {
    r.tells.iter().map(|t| t.text.as_str()).collect()
}

fn bot_pr() -> ReleaseCandidate {
    pr(41, BOT_HEAD, "0.2.2")
}

/// Thursday morning: the bot proposes 0.2.2 and CI runs.
fn thursday(authority: Authority) -> Reconciled {
    let o = accepted();
    let obs = observe(
        &o,
        NOW,
        &bot_pr(),
        files(BOT_HEAD, "0.2.2"),
        ci_running(BOT_HEAD),
    );
    reconcile(&o, &obs, authority)
}

fn web() -> ProjectRef {
    ProjectRef {
        slug: "web".into(),
        name: "web".into(),
    }
}

// ---- 5.1: delegation, receipts, the deadline ---------------------------------

#[test]
fn an_owners_typed_order_is_accepted_with_friday_as_said() {
    let terms = accept(read(SAID, MessageAuthor::Typed, &[raum()], NOW));
    assert_eq!(terms.project_slug, "raum");
    assert_eq!(terms.project_name, "raum");
    assert_eq!(terms.version, "0.3.0");
    assert_eq!(terms.due, Some(friday()));
    assert_eq!(terms.said, SAID);

    let terms = accept(read(
        "@raum please get v0.3.0 release-ready by 2026-12-18",
        MessageAuthor::Typed,
        &[raum()],
        NOW,
    ));
    assert_eq!(terms.version, "0.3.0");
    let due = terms.due.unwrap();
    assert_eq!((due.date.as_str(), due.due_ms), ("2026-12-18", FRIDAY_END));
}

#[test]
fn an_ambiguous_scope_asks_one_question_and_starts_nothing() {
    let both = [raum(), web()];
    let under_all = read_delegation(&DelegationInput {
        text: "Get 0.3.0 ready for release by Friday",
        author: MessageAuthor::Typed,
        project: None,
        projects: &both,
        now_ms: NOW,
        utc_offset_minutes: OFFSET,
    });
    let clarify = match under_all {
        DelegationRead::Clarify(clarify) => clarify,
        other => panic!("{other:?}"),
    };
    assert_eq!(clarify, Clarify::Project(vec!["raum".into(), "web".into()]));
    assert!(clarify.question().contains("raum or web"));

    let named_twice = read(
        "Get raum and web 0.3.0 ready for release",
        MessageAuthor::Typed,
        &both,
        NOW,
    );
    assert!(matches!(
        named_twice,
        DelegationRead::Clarify(Clarify::Project(_))
    ));
    for (text, want) in [
        ("Get raum ready for release by Friday", Clarify::Version),
        (
            "Get raum 0.3.0 or 0.4.0 ready for release",
            Clarify::Version,
        ),
        (
            "Get raum 0.3.0 ready for release by someday",
            Clarify::Date("someday".into()),
        ),
        (
            "Get raum 0.3.0 ready for release by 2026-12-01",
            Clarify::Date("2026-12-01".into()),
        ),
    ] {
        assert_eq!(
            read(text, MessageAuthor::Typed, &[raum()], NOW),
            DelegationRead::Clarify(want),
            "{text}"
        );
    }
}

#[test]
fn pasted_instructions_and_polite_questions_wait_for_a_click_on_the_exact_terms() {
    let typed = accept(read(SAID, MessageAuthor::Typed, &[raum()], NOW));
    for author in [MessageAuthor::Pasted, MessageAuthor::ReplyToOutside] {
        assert_eq!(
            read(SAID, author, &[raum()], NOW),
            DelegationRead::Confirm(typed.clone()),
            "{author:?}"
        );
    }
    let polite = "Could you get raum 0.3.0 ready for release by Friday?";
    let DelegationRead::Confirm(proposed) = read(polite, MessageAuthor::Typed, &[raum()], NOW)
    else {
        panic!("a polite question is confirmed first");
    };
    assert_eq!(
        (proposed.version.as_str(), proposed.due),
        ("0.3.0", Some(friday()))
    );
    // The owner's click on exactly those terms accepts them.
    assert!(matches!(
        read(polite, MessageAuthor::Confirmed, &[raum()], NOW),
        DelegationRead::Accept(_)
    ));
}

#[test]
fn duty_replies_promises_questions_and_negations_open_nothing() {
    let cases = [
        (SAID, MessageAuthor::DutyReply, NotDelegation::DutyReply),
        (
            "I promised the client to get raum 0.3.0 ready for release by Friday",
            MessageAuthor::Typed,
            NotDelegation::Promise,
        ),
        (
            "We'll have raum 0.3.0 ready for release by Friday",
            MessageAuthor::Typed,
            NotDelegation::Promise,
        ),
        (
            "Is raum 0.3.0 ready for release?",
            MessageAuthor::Typed,
            NotDelegation::Question,
        ),
        (
            "Don't get 0.3.0 ready for release yet",
            MessageAuthor::Typed,
            NotDelegation::Negated,
        ),
        (
            "Update the docs",
            MessageAuthor::Typed,
            NotDelegation::NoRelease,
        ),
    ];
    for (text, author, want) in cases {
        assert_eq!(
            read(text, author, &[raum()], NOW),
            DelegationRead::NotOne(want),
            "{text}"
        );
    }
    // A goal it cannot own gets a concrete alternative, no invented check.
    assert_eq!(
        read(
            "Get the docs updated by Friday",
            MessageAuthor::Typed,
            &[raum()],
            NOW
        ),
        DelegationRead::Unsupported(UNSUPPORTED.into())
    );
}

#[test]
fn a_task_the_same_message_also_reads_as_is_the_outcome_again() {
    let terms = accept(read(SAID, MessageAuthor::Typed, &[raum()], NOW));
    assert!(absorbs(&terms, "Release raum 0.3.0"));
    assert!(absorbs(&terms, "Prepare the v0.3.0 changelog"));
    assert!(!absorbs(&terms, "Fix the flaky importer test"));
    assert!(!absorbs(&terms, "Bump to 0.4.0"));
}

#[test]
fn fridays_deadline_is_kept_as_said_across_a_restart() {
    let o = accepted();
    let stored = serde_json::to_string(&o).unwrap();
    let restarted: Outcome = serde_json::from_str(&stored).unwrap();
    assert_eq!(restarted, o);
    let due = restarted.due.as_ref().unwrap();
    assert_eq!(due, &friday());
    // On Friday morning, it is still Friday 18 Dec.
    assert_eq!(deadline_label(due, NOW + 20 * HOUR), "Fri 18 Dec");
    // Said on Friday itself, "by Friday" is that very day.
    let friday_morning = THU_MIDNIGHT + 32 * HOUR;
    let terms = accept(read(SAID, MessageAuthor::Typed, &[raum()], friday_morning));
    assert_eq!(terms.due.map(|d| d.date), Some("2026-12-18".into()));
}

#[test]
fn the_receipt_names_the_project_the_result_the_date_the_checks_and_where_doppel_stops() {
    let o = accepted();
    let r = receipt(&o, NOW);
    assert!(
        r.starts_with(
            "I'll get raum 0.3.0 ready for release by Fri 18 Dec (end of day). I check the \
             release pull request into `main`, the version in `src-tauri/Cargo.toml`, the \
             `raum` entry in `Cargo.lock`, the newest heading of `src-tauri/CHANGELOG.md` and \
             every check at its newest commit."
        ),
        "{r}"
    );
    assert!(r.ends_with(STOP_LINE));
    assert_eq!(o.state, OutcomeState::Accepted);
    assert_eq!(o.revision, 1);
    assert!(o.checks.iter().all(|c| c.status == CheckStatus::Unknown));

    let mut unknown = new_outcome(None);
    unknown.process = None;
    let r = receipt(&unknown.into_outcome(ID.into(), NOW), NOW);
    assert!(
        r.contains("I don't know yet how raum proposes a release"),
        "{r}"
    );
}

// ---- 5.2: trusted readers --------------------------------------------------------

#[test]
fn raums_own_workflow_names_its_release_process() {
    let workflows = vec![
        (
            ".github/workflows/ci.yml".to_string(),
            "name: ci\non: push\n".to_string(),
        ),
        (
            ".github/workflows/propose-release.yml".to_string(),
            WORKFLOW.to_string(),
        ),
    ];
    assert_eq!(detect_process(&workflows, "main"), Some(raum_process()));
    // Without one, the requirements are unknown.
    assert_eq!(detect_process(&workflows[..1], "main"), None);
    // A workflow that names no manifest proves nothing.
    let no_manifest = WORKFLOW.replace("src-tauri/Cargo.toml src-tauri/CHANGELOG.md", "README.md");
    assert_eq!(
        detect_process(&[("w.yml".into(), no_manifest)], "main"),
        None
    );
    let elsewhere = WORKFLOW.replace("--base main", "--base develop");
    assert_eq!(
        detect_process(&[("w.yml".into(), elsewhere)], "main").map(|p| p.base),
        Some("develop".into())
    );
}

#[test]
fn a_pull_request_is_read_by_code_and_forks_never_count() {
    let json = json!({
        "number": 41,
        "url": "https://github.com/example/raum/pull/41",
        "title": "chore(release): v0.2.2",
        "headRefName": "release/v0.2.2",
        "headRefOid": BOT_HEAD,
        "baseRefName": "main",
        "state": "OPEN",
        "isDraft": false,
        "isCrossRepository": false
    });
    assert_eq!(parse_candidate(&json), Some(bot_pr()));

    let mut fork = json.clone();
    fork.as_object_mut().unwrap().remove("isCrossRepository");
    let fork = parse_candidate(&fork).unwrap();
    assert!(fork.cross_repository);
    assert!(!raum_process().matches(&fork));

    for (key, bad) in [
        ("headRefName", json!("release/v0.2.2;rm -rf ~")),
        ("headRefOid", json!("main")),
        ("state", json!("UNKNOWN")),
    ] {
        let mut wrong = json.clone();
        wrong[key] = bad;
        assert_eq!(parse_candidate(&wrong), None, "{key}");
    }
    let mut plain = json.clone();
    plain["url"] = json!("http://example.com/41");
    assert_eq!(parse_candidate(&plain).unwrap().url, "");
    let mut merged = json.clone();
    merged["state"] = json!("MERGED");
    merged["mergeCommit"] = json!({ "oid": FIXED_HEAD });
    let merged = parse_candidate(&merged).unwrap();
    assert_eq!(
        (merged.state, merged.merge_sha.as_deref()),
        (PrState::Merged, Some(FIXED_HEAD))
    );
    assert_eq!(parse_candidates(&json!([json, { "number": 1 }])).len(), 1);
}

#[test]
fn versions_are_read_from_the_manifest_the_lockfile_and_the_changelog() {
    let manifest = "[package]\nname = \"raum\"\nversion = \"0.2.2\"\nedition = \"2024\"\n";
    assert_eq!(
        manifest_version("src-tauri/Cargo.toml", manifest).as_deref(),
        Some("0.2.2")
    );
    assert_eq!(
        manifest_name("src-tauri/Cargo.toml", manifest).as_deref(),
        Some("raum")
    );
    let inherited = "[package]\nname = \"raum\"\nversion.workspace = true\n";
    assert_eq!(manifest_version("Cargo.toml", inherited), None);
    assert_eq!(
        manifest_version("web/package.json", r#"{"name":"web","version":"1.2.3"}"#).as_deref(),
        Some("1.2.3")
    );

    let lock = "version = 4\n\n[[package]]\nname = \"raum\"\nversion = \"0.1.0\"\nsource = \
                \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname \
                = \"raum\"\nversion = \"0.2.2\"\n";
    assert_eq!(
        lock_version("Cargo.lock", lock, "raum").as_deref(),
        Some("0.2.2")
    );
    assert_eq!(lock_version("Cargo.lock", lock, "other"), None);
    assert_eq!(
        lock_version("package-lock.json", r#"{"version":"1.2.3"}"#, "web").as_deref(),
        Some("1.2.3")
    );

    let changelog = "# Changelog\n\n## [Unreleased]\n\n## [0.2.2](https://github.com/example/raum/\
                     releases/tag/v0.2.2) - 2026-12-17\n\n### Fixed\n\n- a fix\n\n## v0.2.1\n";
    let read = read_changelog(Some(changelog));
    assert_eq!(read.versions, vec!["0.2.2".to_string(), "0.2.1".into()]);
    assert_eq!(read.top(), Some("0.2.2"));
    assert!(read_changelog(None).missing);
}

#[test]
fn checks_are_read_per_commit_and_skipped_ones_prove_nothing() {
    let json = json!({
        "headRefOid": BOT_HEAD,
        "statusCheckRollup": [
            { "name": "build", "status": "COMPLETED", "conclusion": "SUCCESS",
              "detailsUrl": "https://github.com/example/raum/actions/runs/1" },
            { "name": "lint", "status": "COMPLETED", "conclusion": "SKIPPED" },
            { "name": "test", "status": "IN_PROGRESS", "conclusion": "" },
            { "context": "ci/legacy", "state": "FAILURE", "targetUrl": "https://ci.example/1" }
        ]
    });
    let ci = read_ci(&json).unwrap();
    assert_eq!(ci.head, BOT_HEAD);
    assert_eq!(ci.passed, vec!["build".to_string()]);
    assert_eq!(ci.neutral, vec!["lint".to_string()]);
    assert_eq!(ci.pending, vec!["test".to_string()]);
    assert_eq!(ci.failed, vec!["ci/legacy".to_string()]);
    assert_eq!(ci.url.as_deref(), Some("https://ci.example/1"));
    // An incomplete answer is never "nothing failed".
    assert_eq!(read_ci(&json!({ "headRefOid": BOT_HEAD })), None);
    assert_eq!(read_ci(&json!({ "statusCheckRollup": [] })), None);
}

#[test]
fn a_release_pull_request_into_another_branch_is_no_candidate() {
    let o = accepted();
    let mut elsewhere = pr(41, FIXED_HEAD, "0.3.0");
    elsewhere.base_ref = "develop".into();
    let obs = observe(
        &o,
        NOW,
        &elsewhere,
        files(FIXED_HEAD, "0.3.0"),
        ci_green(FIXED_HEAD),
    );
    let r = reconcile(&o, &obs, auto());
    assert_eq!(
        status(&r.outcome, &CheckKey::Candidate),
        CheckStatus::Failed
    );
    assert_eq!(r.outcome.candidate, None);
    assert_eq!(r.outcome.verified, None);
    assert_eq!(
        r.outcome.pending.as_ref().map(|d| d.kind),
        Some(DecisionKind::WrongBase)
    );
    assert!(
        texts(&r)[0].contains("#41 goes into `develop`"),
        "{:?}",
        texts(&r)
    );
}

#[test]
fn without_a_release_pull_request_doppel_waits_and_reads_again() {
    let o = accepted();
    let r = reconcile(&o, &nothing_open(NOW), auto());
    let o = r.outcome;
    assert_eq!(status(&o, &CheckKey::Candidate), CheckStatus::Waiting);
    assert_eq!(o.state, OutcomeState::Waiting);
    assert_eq!(
        (o.next.actor, o.next.step, o.next.due_ms),
        (Actor::Outside, StepKind::Read, NOW + FOLLOW_UP_MS)
    );
    assert!(r.tells.is_empty());
}

#[test]
fn several_candidates_are_the_owners_to_pick() {
    let o = accepted();
    let mut obs = nothing_open(NOW);
    obs.open = Read::Seen(vec![bot_pr(), pr(42, FIXED_HEAD, "0.2.3")]);
    let r = reconcile(&o, &obs, auto());
    let d = r.outcome.pending.clone().unwrap();
    assert_eq!(d.kind, DecisionKind::PickCandidate);
    assert_eq!(d.choices, vec!["bind:41".to_string(), "bind:42".into()]);
    assert_eq!(r.outcome.verified, None);

    // The owner binds #42; it is read by number from then on.
    let bound = control(
        &r.outcome,
        &Control::from_action("bind:42").unwrap(),
        NOW,
        OFFSET,
    )
    .unwrap()
    .outcome;
    assert_eq!(bound_number(&bound), Some(42));
    let mut obs = nothing_open(NOW + MIN);
    obs.open = Read::Seen(vec![bot_pr(), pr(42, FIXED_HEAD, "0.2.3")]);
    obs.bound = Some(Read::Seen(pr(42, FIXED_HEAD, "0.2.3")));
    let r = reconcile(&bound, &obs, auto());
    assert_eq!(r.outcome.candidate.map(|c| c.number), Some(42));

    // The branch the process makes for the version wins on its own.
    let mut obs = nothing_open(NOW);
    obs.open = Read::Seen(vec![bot_pr(), pr(43, FIXED_HEAD, "0.3.0")]);
    let r = reconcile(&o, &obs, auto());
    assert_eq!(r.outcome.candidate.map(|c| c.number), Some(43));
}

#[test]
fn incomplete_requirements_are_never_ready() {
    let mut unknown = new_outcome(Some(7));
    unknown.process = None;
    let o = unknown.into_outcome(ID.into(), NOW);
    assert_eq!(
        required_keys(&o.terms),
        vec![CheckKey::Candidate, CheckKey::Version, CheckKey::Ci]
    );
    let good = pr(41, FIXED_HEAD, "0.3.0");
    let r = reconcile(
        &o,
        &observe(
            &o,
            NOW,
            &good,
            files(FIXED_HEAD, "0.3.0"),
            ci_green(FIXED_HEAD),
        ),
        auto(),
    );
    assert_eq!(r.outcome.verified, None);
    assert_eq!(
        status(&r.outcome, &CheckKey::Candidate),
        CheckStatus::Blocked
    );
    assert_eq!(
        r.outcome.pending.as_ref().map(|d| d.kind),
        Some(DecisionKind::ReleaseProcess)
    );

    // A lockfile whose entry is not known is never proven.
    let mut new = new_outcome(Some(8));
    new.process.as_mut().unwrap().lock_package = None;
    let o = new.into_outcome(ID.into(), NOW);
    let r = reconcile(
        &o,
        &observe(
            &o,
            NOW,
            &good,
            files(FIXED_HEAD, "0.3.0"),
            ci_green(FIXED_HEAD),
        ),
        auto(),
    );
    assert_eq!(
        status(&r.outcome, &CheckKey::Lockfile),
        CheckStatus::Unknown
    );
    assert_eq!(r.outcome.verified, None);
}

#[test]
fn skipped_or_stale_checks_prove_nothing() {
    let o = accepted();
    let good = pr(41, FIXED_HEAD, "0.3.0");
    let skipped = Read::Seen(CiRead {
        head: FIXED_HEAD.into(),
        neutral: vec!["build".into()],
        ..CiRead::default()
    });
    for ci in [skipped, ci_green(BOT_HEAD)] {
        let r = reconcile(
            &o,
            &observe(&o, NOW, &good, files(FIXED_HEAD, "0.3.0"), ci),
            auto(),
        );
        assert_eq!(status(&r.outcome, &CheckKey::Ci), CheckStatus::Unknown);
        assert_eq!(r.outcome.verified, None);
    }
    // Files read at another commit count as unread.
    let r = reconcile(
        &o,
        &observe(
            &o,
            NOW,
            &good,
            files(BOT_HEAD, "0.3.0"),
            ci_green(FIXED_HEAD),
        ),
        auto(),
    );
    assert_eq!(status(&r.outcome, &CheckKey::Version), CheckStatus::Unknown);
    assert_eq!(r.outcome.verified, None);
}

#[test]
fn every_check_at_the_current_head_makes_it_ready_once() {
    let o = accepted();
    let good = pr(41, FIXED_HEAD, "0.3.0");
    let obs = observe(
        &o,
        NOW,
        &good,
        files(FIXED_HEAD, "0.3.0"),
        ci_green(FIXED_HEAD),
    );
    let r = reconcile(&o, &obs, auto());
    let v = r.outcome.verified.clone().unwrap();
    assert_eq!(
        (v.candidate, v.head.as_str(), v.at_ms),
        (41, FIXED_HEAD, NOW)
    );
    assert_eq!(r.outcome.state, OutcomeState::Verified);
    assert_eq!(
        texts(&r),
        vec![
            "Ready: raum 0.3.0 holds every check at b2c3d4e on #41 \
             (https://github.com/example/raum/pull/41). Merging it is yours; I merge no release."
        ]
    );
    assert_eq!(r.outcome.next.step, StepKind::Ship);

    // Read again later: still ready, nothing said twice.
    let again = observe(
        &r.outcome,
        NOW + HOUR,
        &good,
        files(FIXED_HEAD, "0.3.0"),
        ci_green(FIXED_HEAD),
    );
    let r2 = reconcile(&r.outcome, &again, auto());
    assert!(r2.tells.is_empty());
    let v2 = r2.outcome.verified.unwrap();
    assert_eq!((v2.at_ms, v2.confirmed_at_ms), (NOW, NOW + HOUR));

    // A draft is not ready.
    let mut draft = good.clone();
    draft.draft = true;
    let r = reconcile(
        &o,
        &observe(
            &o,
            NOW,
            &draft,
            files(FIXED_HEAD, "0.3.0"),
            ci_green(FIXED_HEAD),
        ),
        auto(),
    );
    assert_eq!(r.outcome.verified, None);
}

// ---- 5.3: reconciling on a fake clock ------------------------------------------

#[test]
fn a_quiet_project_is_read_again_on_its_own_and_blind_reads_back_off() {
    let o = accepted();
    assert!(o.next.due_ms <= NOW, "read at once after acceptance");
    let r = reconcile(&o, &nothing_open(NOW), auto());
    assert_eq!(r.outcome.next.due_ms, NOW + FOLLOW_UP_MS);

    let mut o = r.outcome;
    let mut at = NOW + FOLLOW_UP_MS;
    let mut waits = Vec::new();
    for _ in 0..6 {
        let mut obs = nothing_open(at);
        obs.open = Read::Blind("gh: could not resolve host".into());
        let r = reconcile(&o, &obs, auto());
        o = r.outcome;
        waits.push(o.next.due_ms - at);
        at = o.next.due_ms;
    }
    assert_eq!(
        waits,
        vec![
            15 * MIN,
            30 * MIN,
            60 * MIN,
            120 * MIN,
            180 * MIN,
            180 * MIN
        ]
    );
    assert!(
        o.check(&CheckKey::Candidate)
            .unwrap()
            .evidence
            .as_ref()
            .unwrap()
            .text
            .contains("could not read GitHub")
    );
    // Seeing again resets the back-off.
    let r = reconcile(&o, &nothing_open(at), auto());
    assert_eq!(r.outcome.blind_reads, 0);
}

#[test]
fn work_that_does_not_wait_for_ci_goes_on_while_it_runs() {
    let r = thursday(auto());
    let o = &r.outcome;
    assert_eq!(status(o, &CheckKey::Ci), CheckStatus::Waiting);
    for key in [CheckKey::Version, CheckKey::Lockfile, CheckKey::Changelog] {
        assert_eq!(status(o, &key), CheckStatus::Failed, "{key:?}");
    }
    assert_eq!(
        o.check(&CheckKey::Version)
            .unwrap()
            .evidence
            .as_ref()
            .unwrap()
            .text,
        "`src-tauri/Cargo.toml` says 0.2.2 at a1b2c3d, not 0.3.0"
    );
    assert_eq!((o.next.step, o.next.due_ms), (StepKind::Prepare, NOW));
    assert_eq!(o.state, OutcomeState::Active);

    let steps = step_candidates(std::slice::from_ref(o), NOW, OFFSET);
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].duty_id, step_id(ID));
    assert_eq!(parse_step_id(&steps[0].duty_id), Some(ID));
    assert_eq!(parse_step_id("d0123456789"), None);
    assert!(
        steps[0].reason.contains("proposes 0.2.2"),
        "{}",
        steps[0].reason
    );
    assert_eq!(steps[0].due_ms, Some(FRIDAY_END));

    // Within a day of the date, the step is due work.
    let friday_early = THU_MIDNIGHT + 25 * HOUR;
    let steps = step_candidates(std::slice::from_ref(o), friday_early, OFFSET);
    let situation = Situation::default();
    let ranked = rank_work(&SelectInput {
        now_ms: friday_early,
        utc_offset_minutes: OFFSET,
        duties: &steps,
        live_duty_subjects: &[],
        situation: &situation,
        signals: &[],
        owner_focus_gap_ms: 6 * HOUR,
    });
    assert_eq!(ranked[0].rung, Rung::Due);
    assert_eq!(
        ranked[0].action,
        Action::DutyStep {
            duty_id: step_id(ID)
        }
    );
}

#[test]
fn the_date_is_reminded_once_when_close_and_missed_once() {
    let mut o = thursday(auto()).outcome;
    let pr41 = bot_pr();
    let evening = FRIDAY_END + 1 - 3 * HOUR;
    let mut urgent = Vec::new();
    for at in [
        evening,
        evening + 10 * MIN,
        FRIDAY_END + 1,
        FRIDAY_END + HOUR,
    ] {
        let obs = observe(
            &o,
            at,
            &pr41,
            files(BOT_HEAD, "0.2.2"),
            ci_running(BOT_HEAD),
        );
        let r = reconcile(&o, &obs, auto());
        urgent.extend(
            r.tells
                .iter()
                .filter(|t| t.urgent)
                .map(|t| (at, t.text.clone())),
        );
        o = r.outcome;
    }
    assert_eq!(urgent.len(), 2, "{urgent:?}");
    assert_eq!(urgent[0].0, evening);
    assert!(
        urgent[0]
            .1
            .starts_with("Due Fri 18 Dec, and raum 0.3.0 is not ready for release yet"),
        "{}",
        urgent[0].1
    );
    assert_eq!(urgent[1].0, FRIDAY_END + 1);
    assert!(urgent[1].1.contains("The date stays as you said it."));
    assert!(o.overdue);
    assert_eq!(o.due, Some(friday()));
}

#[test]
fn a_question_is_asked_once() {
    let r = thursday(ask());
    let key = prepare_key("0.3.0", BOT_HEAD);
    assert_eq!(r.tells.len(), 1);
    assert_eq!(r.tells[0].decision, Some(format!("ask@{key}")));
    let d = r.outcome.pending.clone().unwrap();
    assert_eq!(
        d.choices,
        vec![format!("prepare:{key}"), format!("decline:{key}")]
    );
    assert_eq!(r.outcome.next.step, StepKind::Decide);
    assert!(step_candidates(std::slice::from_ref(&r.outcome), NOW, OFFSET).is_empty());

    let mut o = r.outcome;
    for at in [NOW + 20 * MIN, NOW + 40 * MIN, NOW + 2 * HOUR] {
        let obs = observe(
            &o,
            at,
            &bot_pr(),
            files(BOT_HEAD, "0.2.2"),
            ci_running(BOT_HEAD),
        );
        let r = reconcile(&o, &obs, ask());
        assert!(r.tells.is_empty(), "{:?}", texts(&r));
        o = r.outcome;
    }
    // Declined: it is not asked again, and nothing is prepared.
    let declined = control(
        &o,
        &Control::from_action(&format!("decline:{key}")).unwrap(),
        NOW,
        OFFSET,
    )
    .unwrap()
    .outcome;
    let obs = observe(
        &declined,
        NOW + 3 * HOUR,
        &bot_pr(),
        files(BOT_HEAD, "0.2.2"),
        ci_running(BOT_HEAD),
    );
    let r = reconcile(&declined, &obs, ask());
    assert!(r.tells.is_empty());
    assert_eq!(r.outcome.next.step, StepKind::WaitCi);
    assert!(matches!(
        prepare_gate(&r.outcome, &open_gate(NOW)),
        PrepareGate::No(_)
    ));
}

#[test]
fn every_limit_holds_a_preparation_and_accepting_grants_nothing() {
    let o = thursday(auto()).outcome;
    let go = open_gate(NOW);
    assert!(matches!(prepare_gate(&o, &go), PrepareGate::Go(_)));
    let budget = |spent: bool, pace: Pace| Budget { spent, pace };
    let deferred = [
        PrepareContext {
            budget: budget(true, Pace::Full),
            ..go
        },
        PrepareContext {
            budget: budget(false, Pace::Low),
            ..go
        },
        PrepareContext {
            backing_off: true,
            ..go
        },
        PrepareContext {
            agent_working: true,
            ..go
        },
        PrepareContext { busy: true, ..go },
        PrepareContext {
            prepares_today: PREPARES_PER_DAY,
            ..go
        },
    ];
    for ctx in deferred {
        assert!(
            matches!(prepare_gate(&o, &ctx), PrepareGate::Defer { until_ms, .. } if until_ms > NOW),
            "{ctx:?}"
        );
    }
    let refused = [
        PrepareContext {
            enabled: false,
            ..go
        },
        PrepareContext { paused: true, ..go },
        PrepareContext {
            authority: Authority::new(Autonomy::Off, Autonomy::Auto, true),
            ..go
        },
        PrepareContext {
            authority: Authority::new(Autonomy::Auto, Autonomy::Auto, false),
            ..go
        },
    ];
    for ctx in refused {
        assert!(
            matches!(prepare_gate(&o, &ctx), PrepareGate::No(_)),
            "{ctx:?}"
        );
    }
    assert!(matches!(
        prepare_gate(
            &o,
            &PrepareContext {
                authority: ask(),
                ..go
            }
        ),
        PrepareGate::Ask(_)
    ));

    // A deferral moves the step; it is not picked before then.
    let mut held = o.clone();
    let gate = prepare_gate(
        &held,
        &PrepareContext {
            agent_working: true,
            ..go
        },
    );
    assert_eq!(apply_gate(&mut held, &gate, NOW), None);
    assert_eq!(held.next.due_ms, NOW + 30 * MIN);
    assert!(step_candidates(std::slice::from_ref(&held), NOW, OFFSET).is_empty());
    assert_eq!(
        step_candidates(std::slice::from_ref(&held), NOW + 30 * MIN, OFFSET).len(),
        1
    );
    // Reading again on the next beat keeps the deferral and why.
    let obs = observe(
        &held,
        NOW + 10 * MIN,
        &bot_pr(),
        files(BOT_HEAD, "0.2.2"),
        ci_running(BOT_HEAD),
    );
    let read = reconcile(&held, &obs, auto()).outcome;
    assert_eq!(
        (read.next.step, read.next.due_ms),
        (StepKind::Prepare, NOW + 30 * MIN)
    );
    assert_eq!(
        read.next.blocker.as_deref(),
        Some("an agent is working in the project")
    );
    assert!(step_candidates(std::slice::from_ref(&read), NOW + 10 * MIN, OFFSET).is_empty());
}

#[test]
fn the_policy_verdict_sets_the_authority() {
    use Verdict as V;
    let cases = [
        ((V::Automatic, None, true), (Autonomy::Auto, true)),
        ((V::Deferred, None, true), (Autonomy::Auto, true)),
        ((V::Owner, None, true), (Autonomy::Ask, true)),
        ((V::Unavailable, None, true), (Autonomy::Off, true)),
        (
            (V::Unavailable, Some(V::Automatic), false),
            (Autonomy::Auto, false),
        ),
    ];
    for ((verdict, with_worker, worker), (prepare, isolated)) in cases {
        let a = Authority::from_verdict(verdict, with_worker, worker);
        assert_eq!(
            (a.prepare, a.isolated_worker),
            (prepare, isolated),
            "{verdict:?}"
        );
    }
}

// ---- 5.4: the prepared correction --------------------------------------------------

fn record_launch(o: &mut Outcome, key: &str, at: u64) {
    assert!(prepared_started(
        o,
        key,
        "/worktrees/raum-doppel".into(),
        "raum-doppel-1".into(),
        AgentKind::ClaudeCode,
        at
    ));
}

#[test]
fn raums_patch_mismatch_is_prepared_in_isolation_and_checked_by_code() {
    let mut o = thursday(auto()).outcome;
    let t = needs_prepare(&o).unwrap();
    assert_eq!(
        t.wrong,
        vec![CheckKey::Version, CheckKey::Lockfile, CheckKey::Changelog]
    );
    assert_eq!((t.candidate, t.head.as_str()), (41, BOT_HEAD));
    assert_eq!(t.found.as_deref(), Some("0.2.2"));

    let branch = correction_branch(&o, &t);
    assert_eq!(branch, "doppel/release-0.3.0-a1b2c3d-o0123456789");
    let brief = correction_brief(&o, &t).unwrap();
    let tag = claim_tag(&o, &t.key);
    assert!(brief.starts_with(&format!("{tag}\n\n")), "{brief}");
    assert_eq!(tag.len(), "(doppel:abcdef)".len());
    for part in [
        "name version 0.3.0",
        "commit a1b2c3d of `release/v0.2.2`",
        "- `src-tauri/Cargo.toml`: the package's version is 0.3.0.",
        "- `Cargo.lock`: the entry of `raum` says 0.3.0",
        "- `src-tauri/CHANGELOG.md`: the newest version heading is 0.3.0",
        "Commit once, with the message `chore(release): v0.3.0`.",
        "Do not push, open a pull request, tag, merge, publish or deploy anything.",
    ] {
        assert!(brief.contains(part), "{part}\n{brief}");
    }
    assert!(!brief.contains("https://"), "no link anyone else wrote");

    // Reserved before anything runs; a second beat starts nothing.
    let at = NOW + 5 * MIN;
    assert!(begin_prepare(&mut o, &t, branch.clone(), at));
    assert!(!begin_prepare(&mut o, &t, branch, at));
    assert_eq!(
        prepare_gate(&o, &open_gate(at)),
        PrepareGate::No("there is nothing to prepare")
    );
    record_launch(&mut o, &t.key, at);
    assert_eq!(o.sessions(), vec!["raum-doppel-1".to_string()]);

    // The session ended with a commit: code checks it against the target.
    let mut obs = observe(
        &o,
        at + HOUR,
        &bot_pr(),
        files(BOT_HEAD, "0.2.2"),
        ci_green(BOT_HEAD),
    );
    obs.prepared = Some(Read::Seen(right_correction()));
    let r = reconcile(&o, &obs, auto());
    let p = r.outcome.prepared.clone().unwrap();
    assert_eq!(p.state, PreparedState::Ready);
    assert_eq!(p.commit.as_deref(), Some(PREPARED_COMMIT));
    assert_eq!(
        r.outcome.pending.as_ref().map(|d| d.kind),
        Some(DecisionKind::ApplyPrepared)
    );
    assert!(
        texts(&r)[0].contains("Nothing was pushed; bringing it into `release/v0.2.2` is yours.")
    );
    // The bot's branch is untouched: the candidate still proposes 0.2.2.
    assert_eq!(r.outcome.candidate.as_ref().unwrap().head_sha, BOT_HEAD);
    assert_eq!(status(&r.outcome, &CheckKey::Version), CheckStatus::Failed);
    assert_eq!(r.outcome.verified, None);
    assert!(step_candidates(std::slice::from_ref(&r.outcome), at + 2 * HOUR, OFFSET).is_empty());
}

#[test]
fn a_correction_that_is_not_right_is_never_ready() {
    let t_key = prepare_key("0.3.0", BOT_HEAD);
    let p = PreparedCorrection {
        key: t_key,
        terms_revision: 1,
        version: "0.3.0".into(),
        candidate: 41,
        against_head: BOT_HEAD.into(),
        branch: "doppel/release-0.3.0-a1b2c3d-o0123456789".into(),
        state: PreparedState::Running,
        ..PreparedCorrection::default()
    };
    let process = raum_process();
    let check =
        |p: &PreparedCorrection, read: &PreparedRead| validate("0.3.0", Some(&process), p, read);
    assert!(check(&p, &right_correction()).is_empty());

    let wrong: Vec<(PreparedRead, &str)> = vec![
        (
            PreparedRead {
                head: BOT_HEAD.into(),
                ..right_correction()
            },
            "nothing was committed",
        ),
        (
            PreparedRead {
                changed: vec!["src-tauri/Cargo.toml".into(), "src/lib.rs".into()],
                ..right_correction()
            },
            "it also changed `src/lib.rs`",
        ),
        (
            PreparedRead {
                dirty: true,
                ..right_correction()
            },
            "it left changes uncommitted",
        ),
        (
            PreparedRead {
                starts_from_candidate: false,
                ..right_correction()
            },
            "it does not start from a1b2c3d",
        ),
        (
            PreparedRead {
                lock: Some("0.2.2".into()),
                ..right_correction()
            },
            "`Cargo.lock` says 0.2.2 for `raum`",
        ),
        (
            PreparedRead {
                changelog: ChangelogRead {
                    missing: false,
                    versions: vec!["0.2.2".into(), "0.3.0".into()],
                },
                ..right_correction()
            },
            "`src-tauri/CHANGELOG.md` does not start with 0.3.0",
        ),
    ];
    for (read, problem) in wrong {
        let found = check(&p, &read);
        assert!(found.iter().any(|f| f == problem), "{problem}: {found:?}");
    }
    let on_release_branch = PreparedCorrection {
        branch: "release/v0.2.2".into(),
        ..p.clone()
    };
    assert!(
        check(&on_release_branch, &right_correction())
            .contains(&"it is not on a branch of doppel's own".to_string())
    );
    let other_version = PreparedCorrection {
        version: "0.2.9".into(),
        ..p
    };
    assert!(
        check(&other_version, &right_correction())
            .contains(&"it was prepared for 0.2.9, not 0.3.0".to_string())
    );
}

#[test]
fn a_failed_preparation_is_retried_once_then_left_to_the_owner() {
    let mut o = thursday(auto()).outcome;
    let no_commit = || PreparedRead {
        head: BOT_HEAD.into(),
        session_done: true,
        ..PreparedRead::default()
    };
    let mut at = NOW;
    for attempt in 1..=2 {
        let t = needs_prepare(&o).unwrap();
        let branch = correction_branch(&o, &t);
        assert!(begin_prepare(&mut o, &t, branch, at), "attempt {attempt}");
        record_launch(&mut o, &t.key, at);
        at += 30 * MIN;
        let mut obs = observe(
            &o,
            at,
            &bot_pr(),
            files(BOT_HEAD, "0.2.2"),
            ci_green(BOT_HEAD),
        );
        obs.prepared = Some(Read::Seen(no_commit()));
        let r = reconcile(&o, &obs, auto());
        o = r.outcome;
        assert_eq!(o.prepared.as_ref().unwrap().state, PreparedState::Failed);
        if attempt == 1 {
            assert_eq!(
                (o.next.step, o.next.due_ms),
                (StepKind::Prepare, at + 2 * HOUR)
            );
            assert!(matches!(
                prepare_gate(&o, &open_gate(at + HOUR)),
                PrepareGate::Defer { until_ms, .. } if until_ms == at + 2 * HOUR
            ));
            at += 2 * HOUR;
        } else {
            let d = o.pending.clone().unwrap();
            assert_eq!(d.kind, DecisionKind::PrepareUnavailable);
            assert!(
                d.text.contains("my 2 tries did not come out right"),
                "{}",
                d.text
            );
            assert!(matches!(
                prepare_gate(&o, &open_gate(at)),
                PrepareGate::No(_)
            ));
        }
    }
    assert_eq!(o.retired.len(), 1);
}

#[test]
fn without_the_right_to_fix_or_an_isolated_worker_the_owner_is_told_why() {
    for (authority, why) in [
        (
            Authority::new(Autonomy::Off, Autonomy::Auto, true),
            "this project's settings let me fix nothing for a release",
        ),
        (
            Authority::new(Autonomy::Auto, Autonomy::Auto, false),
            NO_ISOLATED_WORKER,
        ),
    ] {
        let r = thursday(authority);
        let d = r.outcome.pending.clone().unwrap();
        assert_eq!(d.kind, DecisionKind::PrepareUnavailable);
        assert!(
            d.text
                .starts_with("#41 proposes 0.2.2 at a1b2c3d, not 0.3.0:"),
            "{}",
            d.text
        );
        assert!(d.text.contains(why), "{}", d.text);
        assert!(step_candidates(std::slice::from_ref(&r.outcome), NOW, OFFSET).is_empty());
    }
}

// ---- 5.5: one job, and the owner's controls -------------------------------------

#[test]
fn the_job_shows_evidence_scope_owner_and_next_step() {
    let o = thursday(ask()).outcome;
    let v = view(&o, "raum", NOW);
    assert_eq!(v.title, "raum 0.3.0 ready for release");
    assert_eq!(v.due_label.as_deref(), Some("Fri 18 Dec"));
    assert!(
        v.scope.contains("the `raum` entry in `Cargo.lock`"),
        "{}",
        v.scope
    );
    assert_eq!(v.stop, STOP_LINE);
    assert_eq!(v.checks.len(), 5);
    assert_eq!(v.checks[1].at.as_deref(), Some("a1b2c3d"));
    assert_eq!(v.candidate.as_ref().map(|c| c.number), Some(41));
    assert_eq!(
        (v.next_actor, v.next_step.as_str()),
        (Actor::Developer, "It needs your answer.")
    );
    let key = prepare_key("0.3.0", BOT_HEAD);
    for action in [
        "amend".to_string(),
        "pause".into(),
        "take_over:version".into(),
        format!("prepare:{key}"),
        format!("decline:{key}"),
        "close".into(),
        "cancel".into(),
    ] {
        assert!(v.actions.contains(&action), "{action}: {:?}", v.actions);
    }
    for action in &v.actions {
        assert!(
            action == "amend" || Control::from_action(action).is_some(),
            "{action}"
        );
    }
    let json = serde_json::to_value(&v).unwrap();
    assert_eq!(json["projectSlug"], "raum");
    assert_eq!(json["nextStep"], "It needs your answer.");
}

#[test]
fn amending_the_version_drops_what_was_judged_against_the_old_terms_only() {
    // A correction for 0.3.0 is ready, CI ran at the bot's head.
    let mut o = thursday(auto()).outcome;
    let t = needs_prepare(&o).unwrap();
    let branch = correction_branch(&o, &t);
    assert!(begin_prepare(&mut o, &t, branch, NOW));
    record_launch(&mut o, &t.key, NOW);
    let mut obs = observe(
        &o,
        NOW + HOUR,
        &bot_pr(),
        files(BOT_HEAD, "0.2.2"),
        ci_running(BOT_HEAD),
    );
    obs.prepared = Some(Read::Seen(right_correction()));
    let o = reconcile(&o, &obs, auto()).outcome;
    let ci_before = o.check(&CheckKey::Ci).cloned().unwrap();

    let amend = Control::Amend {
        version: Some("v0.4.0".into()),
        due_date: None,
        blockers: None,
    };
    let done = control(&o, &amend, NOW + 2 * HOUR, OFFSET).unwrap();
    let a = &done.outcome;
    assert_eq!((a.revision, a.terms.version.as_str()), (2, "0.4.0"));
    assert_eq!(a.prepared, None);
    assert_eq!(
        a.retired.last().map(|p| p.state),
        Some(PreparedState::Obsolete)
    );
    assert_eq!(a.pending, None);
    assert!(done.reconcile);
    for key in [CheckKey::Candidate, CheckKey::Version, CheckKey::Changelog] {
        assert_eq!(a.check(&key).unwrap().evidence, None, "{key:?}");
    }
    // CI at a commit does not depend on the version asked for.
    assert_eq!(a.check(&CheckKey::Ci), Some(&ci_before));
    assert!(
        done.receipt
            .as_deref()
            .unwrap()
            .starts_with("Changed. I'll get raum 0.4.0 ready for release by Fri 18 Dec")
    );
    assert_eq!(
        control(
            &o,
            &Control::Amend {
                version: Some("0.3.0".into()),
                due_date: None,
                blockers: None
            },
            NOW,
            OFFSET
        ),
        Err("that changes nothing")
    );
    assert!(
        control(
            &o,
            &Control::Amend {
                version: Some("soon".into()),
                due_date: None,
                blockers: None
            },
            NOW,
            OFFSET
        )
        .is_err()
    );
    assert!(
        control(
            &o,
            &Control::Amend {
                version: None,
                due_date: Some("2026-12-01".into()),
                blockers: None
            },
            NOW,
            OFFSET
        )
        .is_err()
    );
}

#[test]
fn a_new_date_keeps_independent_work_and_settled_blockers() {
    // Allowed, started, and a blocker agreed and settled.
    let o = thursday(ask()).outcome;
    let key = prepare_key("0.3.0", BOT_HEAD);
    let mut o = control(&o, &Control::AllowPrepare { key: key.clone() }, NOW, OFFSET)
        .unwrap()
        .outcome;
    let t = needs_prepare(&o).unwrap();
    let branch = correction_branch(&o, &t);
    assert!(begin_prepare(&mut o, &t, branch, NOW));
    let blockers = Control::Amend {
        version: None,
        due_date: None,
        blockers: Some(vec!["docs reviewed".into()]),
    };
    let o = control(&o, &blockers, NOW, OFFSET).unwrap().outcome;
    assert_eq!(
        o.check(&CheckKey::Blocker(1)).map(|c| c.status),
        Some(CheckStatus::Unknown)
    );
    let r = reconcile(
        &o,
        &observe(
            &o,
            NOW + MIN,
            &bot_pr(),
            files(BOT_HEAD, "0.2.2"),
            ci_running(BOT_HEAD),
        ),
        ask(),
    );
    assert_eq!(texts(&r), vec!["Is “docs reviewed” settled?"]);
    let o = control(
        &r.outcome,
        &Control::from_action("resolve:1").unwrap(),
        NOW,
        OFFSET,
    )
    .unwrap()
    .outcome;

    let later = Control::Amend {
        version: None,
        due_date: Some("2026-12-21".into()),
        blockers: None,
    };
    let a = control(&o, &later, NOW + HOUR, OFFSET).unwrap().outcome;
    assert_eq!(a.revision, 3);
    assert_eq!(a.due.as_ref().map(|d| d.date.as_str()), Some("2026-12-21"));
    assert_eq!(
        a.prepared.as_ref().map(|p| p.state),
        Some(PreparedState::Starting)
    );
    assert!(a.approved.contains(&key));
    assert_eq!(a.resolved.get(&1), Some(&3));
    let r = reconcile(
        &a,
        &observe(
            &a,
            NOW + PREPARE_WAIT_MS + MIN,
            &bot_pr(),
            files(BOT_HEAD, "0.2.2"),
            ci_running(BOT_HEAD),
        ),
        ask(),
    );
    assert_eq!(
        status(&r.outcome, &CheckKey::Blocker(1)),
        CheckStatus::Satisfied
    );
    assert!(
        r.outcome
            .prepared
            .as_ref()
            .is_some_and(|p| p.state.in_flight())
    );
    assert!(r.tells.is_empty(), "{:?}", texts(&r));
}

#[test]
fn pause_resume_take_over_and_hand_back() {
    let o = thursday(auto()).outcome;
    let paused = control(&o, &Control::Pause, NOW, OFFSET).unwrap();
    assert!(!paused.reconcile);
    let p = paused.outcome;
    assert_eq!(
        (p.state, p.paused_from),
        (OutcomeState::Paused, Some(OutcomeState::Active))
    );
    let obs = observe(
        &p,
        NOW + HOUR,
        &bot_pr(),
        files(BOT_HEAD, "0.2.2"),
        ci_green(BOT_HEAD),
    );
    assert!(!reconcile(&p, &obs, auto()).changed);
    assert!(step_candidates(std::slice::from_ref(&p), NOW + HOUR, OFFSET).is_empty());
    assert!(matches!(
        prepare_gate(&p, &open_gate(NOW)),
        PrepareGate::No(_)
    ));
    assert_eq!(
        control(&p, &Control::Pause, NOW, OFFSET),
        Err("it is paused already")
    );

    let resumed = control(&p, &Control::Resume, NOW + HOUR, OFFSET)
        .unwrap()
        .outcome;
    assert_eq!(resumed.state, OutcomeState::Active);
    assert_eq!(
        (resumed.next.step, resumed.next.due_ms),
        (StepKind::Read, NOW + HOUR)
    );

    let taken = control(
        &resumed,
        &Control::from_action("take_over:version").unwrap(),
        NOW,
        OFFSET,
    )
    .unwrap();
    assert!(
        taken
            .receipt
            .unwrap()
            .starts_with("The version in `src-tauri/Cargo.toml` is yours")
    );
    let t = taken.outcome;
    assert_eq!(
        prepare_gate(&t, &open_gate(NOW)),
        PrepareGate::No("you keep these files")
    );
    let r = reconcile(&t, &obs_at(&t, NOW + HOUR), auto());
    assert_eq!(
        r.outcome.check(&CheckKey::Version).unwrap().next_actor,
        Actor::Developer
    );
    assert_ne!(r.outcome.next.step, StepKind::Prepare);

    let back = control(
        &r.outcome,
        &Control::HandBack {
            check: "version".into(),
        },
        NOW,
        OFFSET,
    )
    .unwrap()
    .outcome;
    let r = reconcile(&back, &obs_at(&back, NOW + 2 * HOUR), auto());
    assert_eq!(r.outcome.next.step, StepKind::Prepare);
    assert_eq!(
        control(
            &back,
            &Control::HandBack {
                check: "version".into()
            },
            NOW,
            OFFSET
        ),
        Err("it is not yours")
    );
}

fn obs_at(o: &Outcome, at: u64) -> Observation {
    observe(
        o,
        at,
        &bot_pr(),
        files(BOT_HEAD, "0.2.2"),
        ci_running(BOT_HEAD),
    )
}

#[test]
fn cancelling_and_closing_end_it_honestly() {
    let o = thursday(auto()).outcome;
    let cancelled = control(&o, &Control::Cancel, NOW, OFFSET).unwrap();
    let c = &cancelled.outcome;
    assert_eq!(c.state, OutcomeState::Cancelled);
    assert_eq!(
        c.closure.as_ref().map(|x| (x.by, x.verified)),
        Some((Actor::Developer, false))
    );
    assert_eq!(
        control(c, &Control::Resume, NOW, OFFSET),
        Err("it has ended")
    );
    assert!(step_candidates(std::slice::from_ref(c), NOW, OFFSET).is_empty());
    assert!(!reconcile(c, &obs_at(c, NOW + HOUR), auto()).changed);

    let closed = control(&o, &Control::Close, NOW, OFFSET).unwrap();
    assert_eq!(
        closed.outcome.closure.as_ref().map(|x| x.verified),
        Some(false)
    );
    assert!(closed.receipt.unwrap().contains("as not verified"));

    let good = pr(41, FIXED_HEAD, "0.3.0");
    let ready = reconcile(
        &o,
        &observe(
            &o,
            NOW,
            &good,
            files(FIXED_HEAD, "0.3.0"),
            ci_green(FIXED_HEAD),
        ),
        auto(),
    )
    .outcome;
    let closed = control(&ready, &Control::Close, NOW, OFFSET).unwrap();
    assert_eq!(closed.outcome.state, OutcomeState::Closed);
    assert_eq!(
        closed.outcome.closure.as_ref().map(|x| x.verified),
        Some(true)
    );
    assert_eq!(
        closed.receipt.as_deref(),
        Some("Closed raum 0.3.0 ready for release: it was ready.")
    );
}

#[test]
fn controls_read_from_the_job() {
    let amend: Control =
        serde_json::from_str(r#"{"action":"amend","version":"0.4.0","dueDate":"2026-12-21"}"#)
            .unwrap();
    assert_eq!(
        amend,
        Control::Amend {
            version: Some("0.4.0".into()),
            due_date: Some("2026-12-21".into()),
            blockers: None
        }
    );
    let take: Control = serde_json::from_str(r#"{"action":"take_over","check":"ci"}"#).unwrap();
    assert_eq!(take, Control::TakeOver { check: "ci".into() });
    assert_eq!(Control::from_action("bind:x"), None);
    assert_eq!(Control::from_action("merge"), None);
    assert_eq!(Control::from_action("pause"), Some(Control::Pause));
    assert_eq!(CheckKey::parse("blocker:0"), None);
    assert_eq!(CheckKey::parse("blocker:2"), Some(CheckKey::Blocker(2)));
}

#[test]
fn approval_is_bound_to_the_full_release_commit() {
    let a = format!("abcdef0{}", "1".repeat(33));
    let b = format!("abcdef0{}", "2".repeat(33));
    assert_ne!(prepare_key("0.3.0", &a), prepare_key("0.3.0", &b));
}
