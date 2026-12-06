use serde_json::json;

use super::*;
use crate::doppel::duty::work::{
    self, GateInput, Material, Tier, spec, step_gate, step_tier, wants_step,
};
use crate::doppel::duty::{Budget, HOUR_MS};
use crate::doppel::situation::FocusEvidence;
use crate::doppel::{HARNESSES, HeadlessHarness, HeadlessMode, ModelTier, RunRequest};

const NOW: u64 = 1_796_385_600_000; // 4 Dec 2026, 12:00 UTC

fn evidence(kind: EvidenceKind, at_ms: u64) -> FocusEvidence {
    FocusEvidence {
        kind,
        at_ms,
        excerpt: "make the first install easier".into(),
        reference: None,
    }
}

fn owner_focus() -> Focus {
    Focus {
        id: "f1".into(),
        text: "first install easier".into(),
        set_by: FocusSource::Owner,
        origin: Origin::DeveloperTyped,
        at_ms: NOW - 2 * DAY_MS,
        expires_ms: NOW + 30 * DAY_MS,
        ..Focus::default()
    }
}

/// doppel's guess, backed by a typed prompt today and a commit yesterday.
fn drafted_focus() -> Focus {
    Focus {
        id: "f2".into(),
        text: "demo by Friday".into(),
        set_by: FocusSource::Drafted,
        origin: Origin::ObservedByCode,
        at_ms: NOW - DAY_MS,
        expires_ms: NOW + 7 * DAY_MS,
        evidence: vec![
            evidence(EvidenceKind::Commit, NOW - DAY_MS),
            evidence(EvidenceKind::Prompt, NOW - HOUR_MS),
        ],
        ..Focus::default()
    }
}

fn input(focus: Option<&Focus>, research: Autonomy) -> EvolveInput<'_> {
    EvolveInput {
        focus,
        ideas_days: 0,
        research,
        muted: false,
        ready: true,
        last_done_ms: 0,
        last_offer_ms: 0,
        pace: Pace::Full,
        now_ms: NOW,
    }
}

fn opened(run: EvolveRun, focus: Option<&Focus>) -> Duty {
    let new = opens(run, focus, 0, NOW).unwrap();
    Duty {
        id: "d1".into(),
        kind: new.kind,
        subject: new.subject,
        title: new.title,
        state: new.state,
        next_actor: new.next_actor,
        step: new.step,
        origin: new.origin,
        result: new.result,
        detail: new.detail,
        run_cap: new.run_cap,
        cost_cap_micros: new.cost_cap_micros,
        created_at_ms: NOW,
        actor_since_ms: NOW,
        step_since_ms: NOW,
        ..Duty::default()
    }
}

fn material() -> ExploreMaterial {
    ExploreMaterial {
        project: "shop".into(),
        root: "/repo".into(),
        offset_min: 0,
        ..ExploreMaterial::default()
    }
}

#[test]
fn evolve_follows_focus_origin_research_and_pace() {
    let owner = owner_focus();
    let drafted = drafted_focus();
    let mut weak = drafted_focus();
    weak.evidence.truncate(1);
    let plan = |focus: Option<&Focus>, research| evolve_plan(&input(focus, research));

    // The table of plan 60 §3.4.
    assert_eq!(plan(Some(&owner), Autonomy::Auto), Some(EvolveRun::Strong));
    assert_eq!(plan(Some(&owner), Autonomy::Ask), Some(EvolveRun::Offer));
    assert_eq!(
        plan(Some(&drafted), Autonomy::Auto),
        Some(EvolveRun::Strong)
    );
    assert_eq!(plan(Some(&drafted), Autonomy::Ask), Some(EvolveRun::Offer));
    assert_eq!(plan(Some(&weak), Autonomy::Auto), None);
    assert_eq!(plan(Some(&weak), Autonomy::Ask), None);
    assert_eq!(plan(None, Autonomy::Auto), None);
    assert_eq!(plan(None, Autonomy::Ask), None);
    // Research off: nothing at all, even the owner's focus.
    assert_eq!(plan(Some(&owner), Autonomy::Off), None);

    // The hand-set `ideas_days` without a focus: general ideas, only on
    // its own.
    let general = |research, last_done_ms| {
        evolve_plan(&EvolveInput {
            ideas_days: 10,
            last_done_ms,
            ..input(None, research)
        })
    };
    assert_eq!(general(Autonomy::Auto, 0), Some(EvolveRun::Strong));
    assert_eq!(general(Autonomy::Ask, 0), None);
    assert_eq!(general(Autonomy::Auto, NOW - 9 * DAY_MS), None);
    assert_eq!(
        general(Autonomy::Auto, NOW - 10 * DAY_MS),
        Some(EvolveRun::Strong)
    );

    // The cadence: the owner's focus weekly, a guess every two weeks; an
    // offer counts from the last offer.
    let at = |focus, research, done, offered| {
        evolve_plan(&EvolveInput {
            last_done_ms: done,
            last_offer_ms: offered,
            ..input(Some(focus), research)
        })
    };
    assert_eq!(at(&owner, Autonomy::Auto, NOW - 6 * DAY_MS, 0), None);
    assert_eq!(
        at(&owner, Autonomy::Auto, NOW - 7 * DAY_MS, NOW),
        Some(EvolveRun::Strong)
    );
    assert_eq!(at(&owner, Autonomy::Ask, 0, NOW - 6 * DAY_MS), None);
    assert_eq!(
        at(&owner, Autonomy::Ask, NOW, NOW - 7 * DAY_MS),
        Some(EvolveRun::Offer)
    );
    assert_eq!(at(&drafted, Autonomy::Auto, NOW - 13 * DAY_MS, 0), None);
    assert_eq!(
        at(&drafted, Autonomy::Auto, NOW - 14 * DAY_MS, 0),
        Some(EvolveRun::Strong)
    );

    // Pace below full, before the first overview, or `ideas` muted:
    // nothing.
    for pace in [Pace::Saving, Pace::Low, Pace::Spent] {
        assert_eq!(
            evolve_plan(&EvolveInput {
                pace,
                ..input(Some(&owner), Autonomy::Auto)
            }),
            None,
            "{pace:?}"
        );
    }
    assert_eq!(
        evolve_plan(&EvolveInput {
            ready: false,
            ..input(Some(&owner), Autonomy::Auto)
        }),
        None
    );

    // What it opens: the focus's id and the day in the subject, its title
    // and its origin; the offer is a cheap run, the exploration a stronger
    // one.
    let offer = opened(EvolveRun::Offer, Some(&owner));
    assert_eq!(offer.subject, "explore:f1:2026-12-04");
    assert_eq!(offer.title, "Toward “first install easier”");
    assert_eq!(offer.origin, Origin::DeveloperTyped);
    assert_eq!(step_tier(&offer), Some(Tier::Cheap));
    assert!(wants_step(&offer, NOW));
    let strong = opened(EvolveRun::Strong, None);
    assert_eq!(strong.subject, "explore:general:2026-12-04");
    assert_eq!(strong.title, "Ideas for this project");
    assert_eq!(step_tier(&strong), Some(Tier::Strong));

    // A waiting exploration goes when the focus changes, when research no
    // longer lets it run on its own, and an unanswered offer after its
    // days.
    let eligible_now = |focus, research| eligible(&input(focus, research));
    assert_eq!(
        stale(
            &offer,
            Some(&owner),
            eligible_now(Some(&owner), Autonomy::Ask),
            0,
            NOW
        ),
        None
    );
    assert_eq!(
        stale(
            &offer,
            Some(&drafted),
            eligible_now(Some(&drafted), Autonomy::Ask),
            0,
            NOW
        ),
        Some("The direction changed.")
    );
    let auto_owner = opened(EvolveRun::Strong, Some(&owner));
    assert_eq!(
        stale(
            &auto_owner,
            Some(&owner),
            eligible_now(Some(&owner), Autonomy::Ask),
            0,
            NOW
        ),
        Some("This exploration no longer fits.")
    );
    // The cadence or the pace do not make it stale: it waits for its step.
    let saving = eligible(&EvolveInput {
        pace: Pace::Low,
        last_done_ms: NOW,
        ..input(Some(&owner), Autonomy::Auto)
    });
    assert_eq!(stale(&auto_owner, Some(&owner), saving, 0, NOW), None);
    let mut offered = offer.clone();
    offered.step = STEP_OFFERED.into();
    offered.state = DutyState::Waiting;
    offered.next_actor = Actor::Developer;
    let ask = eligible_now(Some(&owner), Autonomy::Ask);
    assert_eq!(
        stale(&offered, Some(&owner), ask, 0, NOW + 6 * DAY_MS),
        None
    );
    assert_eq!(
        stale(&offered, Some(&owner), ask, 0, NOW + 7 * DAY_MS),
        Some("Not taken up.")
    );
}

#[test]
fn a_drafted_focus_is_low_risk_only_with_two_typed_sources_on_two_days() {
    assert!(low_risk(&drafted_focus(), NOW));
    // The owner's focus is not a guess.
    assert!(!low_risk(&owner_focus(), NOW));
    // One source, or two on the same day.
    let mut one = drafted_focus();
    one.evidence.truncate(1);
    assert!(!low_risk(&one, NOW));
    let mut same_day = drafted_focus();
    same_day.evidence = vec![
        evidence(EvidenceKind::Prompt, NOW - 2 * HOUR_MS),
        evidence(EvidenceKind::Commit, NOW - HOUR_MS),
    ];
    assert!(!low_risk(&same_day, NOW));
    // Messages to doppel are not the developer's own work.
    let mut messages = drafted_focus();
    messages.evidence = vec![
        evidence(EvidenceKind::Message, NOW - DAY_MS),
        evidence(EvidenceKind::Message, NOW - HOUR_MS),
    ];
    assert!(!low_risk(&messages, NOW));
    // Older than a week, or expired.
    let mut old = drafted_focus();
    old.evidence = vec![
        evidence(EvidenceKind::Prompt, NOW - 9 * DAY_MS),
        evidence(EvidenceKind::Commit, NOW - 8 * DAY_MS),
    ];
    assert!(!low_risk(&old, NOW));
    let mut expired = drafted_focus();
    expired.expires_ms = NOW;
    assert!(!low_risk(&expired, NOW));
}

#[test]
fn a_failed_or_refused_run_is_not_counted_as_done() {
    let owner = owner_focus();
    let mut d = opened(EvolveRun::Strong, Some(&owner));
    let m = Material::Explore(Box::new(material()));
    // An answer code cannot use is an error: the duty stays open and asks
    // again after the backoff, and nothing says it was done.
    for bad in [json!({}), json!({"findings": []}), json!("nothing")] {
        assert!(work::apply_answer(&mut d, &bad, &m, NOW).is_err(), "{bad}");
        assert!(d.state.is_live());
        assert_eq!(d.step, ASK_STEP);
    }
    work::step_failed(&mut d, "the answer has no findings", NOW);
    assert!(d.state.is_live() && d.retry_at_ms.is_some());
    assert!(work::still_asking(&d));
    // The plan still says it is due: only a run that worked is stamped.
    assert_eq!(
        evolve_plan(&input(Some(&owner), Autonomy::Auto)),
        Some(EvolveRun::Strong)
    );
    // A gate refusal writes nothing that counts either: research no longer
    // `auto` skips the stronger step on its own.
    let g = GateInput {
        duty: &d,
        spec: spec(DutyKind::Evolve).unwrap(),
        budget: Budget {
            spent: false,
            pace: Pace::Full,
            frees_at_ms: None,
        },
        estimate_micros: Some(10_000),
        paused: false,
        muted: false,
        backing_off: false,
        session_working: false,
        kind_runs_today: 0,
        oldest_kind_run_ms: None,
        look_runs_today: 0,
        look_share: 10,
        strong_runs_today: 0,
        strong_cap: 2,
        research_auto: false,
        step_in_flight: false,
        now_ms: NOW,
    };
    let refused = step_gate(&g).unwrap_err();
    assert_eq!(refused.why, "Investigations wait for you");
    assert!(!refused.block && refused.retry_at_ms.is_none());
    // The offer is cheap: it is not an investigation and may run.
    let offer = opened(EvolveRun::Offer, Some(&owner));
    assert_eq!(step_gate(&GateInput { duty: &offer, ..g }), Ok(()));
    // A developer's Not needed counts as had.
    let mut dropped = offer.clone();
    dropped.state = DutyState::Dropped;
    dropped.origin = Origin::DeveloperClick;
    dropped.closed_at_ms = Some(NOW - DAY_MS);
    let mut quiet = offer;
    quiet.id = "d2".into();
    quiet.state = DutyState::Dropped;
    quiet.closed_at_ms = Some(NOW);
    assert_eq!(dropped_ms(&[dropped, quiet]), NOW - DAY_MS);
}

#[test]
fn nothing_warranted_is_a_complete_answer() {
    let owner = owner_focus();
    // On its own: done, in one line, and nothing journalled.
    let mut d = opened(EvolveRun::Strong, Some(&owner));
    let m = Material::Explore(Box::new(material()));
    let tells = work::apply_answer(
        &mut d,
        &json!({"findings": [], "nothing": "the install is already one command"}),
        &m,
        NOW,
    )
    .unwrap();
    assert_eq!(tells.len(), 1);
    assert_eq!(
        tells[0].text,
        "Toward “first install easier” (your focus since 2 Dec): nothing worth your time this \
         time (the install is already one command)."
    );
    assert_eq!(d.state, DutyState::Done);
    assert_eq!(
        d.result.as_deref(),
        Some("Nothing worth your time this time (the install is already one command).")
    );
    assert_eq!(journal_text(&d), None);
    // An offer without a question: done, quietly.
    let mut offer = opened(EvolveRun::Offer, Some(&owner));
    let tells =
        work::apply_answer(&mut offer, &json!({"question": null, "why": null}), &m, NOW).unwrap();
    assert!(tells.is_empty());
    assert_eq!(offer.state, DutyState::Done);
    // After a click the developer asked: told why.
    let mut clicked = opened(EvolveRun::Offer, Some(&owner));
    assert!(begin_explore(&mut clicked));
    assert!(!begin_explore(&mut clicked), "not twice");
    assert!(actions(&clicked).is_empty());
    let tells = explored(
        &mut clicked,
        "**NOTHING WARRANTED:** it is one command already.",
        0,
        NOW,
    );
    assert_eq!(clicked.state, DutyState::Done);
    assert_eq!(tells.len(), 1);
    assert_eq!(
        tells[0].text,
        "Toward “first install easier” (your focus since 2 Dec): nothing worth your time this \
         time (it is one command already)."
    );
}

#[test]
fn an_exploration_answer_is_checked_redacted_and_kept_short() {
    let owner = owner_focus();
    let mut d = opened(EvolveRun::Strong, Some(&owner));
    let mut m = ExploreMaterial {
        files: [("src/install.rs".to_string(), 40)].into_iter().collect(),
        ..material()
    };
    let token = format!("ghp_{}", "a".repeat(36));
    let answer = json!({
        "findings": [
            {
                "title": format!("Ship a one-line installer {}", "word ".repeat(40)),
                "why": format!("the README asks for {token}"),
                "files": ["src/install.rs:12", "src/install.rs:400", "/etc/passwd:1", ".env:1"],
                "size": "a day",
            },
            { "title": "Two", "why": "", "files": [], "size": "" },
            { "title": "Three", "why": "", "files": [], "size": "" },
            { "title": "Four", "why": "", "files": [], "size": "" },
        ],
        "nothing": null,
    });
    // Code counts the lines of the files the answer names, and nothing
    // outside the project or secret.
    let mut confirm = Material::Explore(Box::new(m.clone()));
    assert_eq!(confirm.paths_to_confirm(&answer), ["src/install.rs"]);
    confirm.confirm("src/install.rs", Some(40));
    m.files.insert("src/install.rs".into(), 40);
    let tells = apply_answer(&mut d, &answer, &m, NOW).unwrap();
    let kept = EvolveDetail::of(&d);
    assert_eq!(kept.findings.len(), MAX_FINDINGS);
    assert!(kept.findings[0].title.chars().count() <= MAX_TITLE_CHARS);
    assert!(!kept.findings[0].why.contains("ghp_"));
    assert_eq!(kept.findings[0].files, ["src/install.rs:12"]);
    assert_eq!(kept.origin, Origin::ModelFromProject);
    assert_eq!(d.state, DutyState::Done);
    assert_eq!(tells.len(), 1);
    assert!(
        tells[0]
            .text
            .starts_with("Toward “first install easier” (your focus since 2 Dec):\n1. Ship"),
        "{}",
        tells[0].text
    );
    assert!(tells[0].text.contains("(src/install.rs:12; a day)."));
    assert!(tells[0].text.contains("\n3. Three."));
    let journal = journal_text(&d).unwrap();
    assert!(journal.starts_with("Exploring toward “first install easier”, found:\n- Ship"));
}

#[test]
fn an_offer_waits_for_the_developers_click() {
    let drafted = drafted_focus();
    let mut d = opened(EvolveRun::Offer, Some(&drafted));
    let m = Material::Explore(Box::new(material()));
    let job = work::job(&d, &work::this_run(None), &m, NOW).unwrap();
    // No tools at all, shown the focus and the developer's own lines.
    assert!(job.tool_less);
    assert!(job.prompt.contains("demo by Friday (doppel's guess"));
    assert!(
        job.prompt
            .contains("typed 4 Dec: make the first install easier")
    );
    assert!(job.prompt.contains("committed 3 Dec:"));
    let tells = work::apply_answer(
        &mut d,
        &json!({"question": "Why does the demo fail on a clean machine?", "why": "it did twice"}),
        &m,
        NOW,
    )
    .unwrap();
    assert_eq!(
        tells[0].text,
        "Toward “demo by Friday” (my guess from your prompts): I could look into “Why does the \
         demo fail on a clean machine?”"
    );
    assert_eq!(
        (d.state, d.next_actor, d.step.as_str()),
        (DutyState::Waiting, Actor::Developer, STEP_OFFERED)
    );
    assert!(!wants_step(&d, NOW + DAY_MS));
    assert_eq!(actions(&d), [ACTION_EXPLORE, ACTION_DROP]);
    // The click runs it; a failure puts it back for the next click.
    assert!(begin_explore(&mut d));
    explore_failed(&mut d, "the harness timed out", NOW);
    assert_eq!(d.step, STEP_OFFERED);
    assert_eq!(d.next_actor, Actor::Developer);
    assert!(d.state.is_live());
    // The clicked brief asks with the question and may read the web.
    let brief = explore_brief(&d, &material(), NOW);
    assert!(brief.contains("You can read the code and the web; you change nothing."));
    assert!(brief.contains("Question to start from: Why does the demo fail"));
    assert!(brief.contains("`NOTHING WARRANTED: <reason>`"));
    // Its report is the developer's message, under its direction.
    assert!(begin_explore(&mut d));
    let tells = explored(&mut d, "1. Pin the Node version.", 0, NOW);
    assert_eq!(d.state, DutyState::Done);
    assert_eq!(
        tells.last().unwrap().text,
        "Toward “demo by Friday” (my guess from your prompts):\n1. Pin the Node version."
    );
    assert_eq!(EvolveDetail::of(&d).origin, Origin::ModelFromOutsideText);
}

#[test]
fn old_last_ideas_ms_is_read_once() {
    let mut work = WorkMemory::default();
    assert!(seed_done(&mut work, NOW - 3 * DAY_MS));
    assert_eq!(work.evolve_done_ms, Some(NOW - 3 * DAY_MS));
    // Read once: a later value of the old field changes nothing.
    assert!(!seed_done(&mut work, NOW));
    assert_eq!(work.evolve_done_ms, Some(NOW - 3 * DAY_MS));
    // A ledger that never had ideas reads 0: the first comes when due.
    let mut fresh = WorkMemory::default();
    assert!(seed_done(&mut fresh, 0));
    assert_eq!(fresh.evolve_done_ms, Some(0));
    // It survives a round trip, and an old ledger without it reads `None`.
    let back: WorkMemory = serde_json::from_value(serde_json::to_value(&work).unwrap()).unwrap();
    assert_eq!(back.evolve_done_ms, Some(NOW - 3 * DAY_MS));
    let old: WorkMemory = serde_json::from_value(json!({"tidyLastMs": 5})).unwrap();
    assert_eq!(old.evolve_done_ms, None);
}

#[test]
fn a_muted_ideas_source_stops_evolve() {
    let owner = owner_focus();
    for research in [Autonomy::Auto, Autonomy::Ask] {
        assert_eq!(
            evolve_plan(&EvolveInput {
                muted: true,
                ..input(Some(&owner), research)
            }),
            None
        );
    }
    let mut d = opened(EvolveRun::Strong, Some(&owner));
    drop_muted(&mut d);
    assert_eq!(d.state, DutyState::Dropped);
    assert_eq!(d.result.as_deref(), Some("You switched exploring off."));
    // The gate stops a step of a muted source too.
    let d = opened(EvolveRun::Strong, Some(&owner));
    assert_eq!(
        spec(DutyKind::Evolve).unwrap().source,
        crate::doppel::WATCH_IDEAS
    );
    let g = GateInput {
        duty: &d,
        spec: spec(DutyKind::Evolve).unwrap(),
        budget: Budget {
            spent: false,
            pace: Pace::Full,
            frees_at_ms: None,
        },
        estimate_micros: None,
        paused: false,
        muted: true,
        backing_off: false,
        session_working: false,
        kind_runs_today: 0,
        oldest_kind_run_ms: None,
        look_runs_today: 0,
        look_share: 10,
        strong_runs_today: 0,
        strong_cap: 2,
        research_auto: true,
        step_in_flight: false,
        now_ms: NOW,
    };
    assert_eq!(step_gate(&g).unwrap_err().why, "You switched this off");
}

const WEB: [&str; 5] = ["WebSearch", "WebFetch", "--search", "websearch", "webfetch"];

fn web_in(harness: &dyn HeadlessHarness, mode: HeadlessMode<'_>, prompt: &str) -> bool {
    let model = harness.default_model(ModelTier::Strong);
    let spec = harness.spec(&RunRequest {
        mode,
        model: model.as_ref(),
        system_prompt: "SYS",
        prompt,
        project_root: std::path::Path::new("/repo"),
        scratch: std::path::Path::new("/state/doppel/p"),
    });
    let all = format!("{spec:?}");
    WEB.iter().any(|w| all.contains(w))
}

#[test]
fn an_exploration_started_on_its_own_has_no_web() {
    let owner = owner_focus();
    let d = opened(EvolveRun::Strong, Some(&owner));
    let m = Material::Explore(Box::new(material()));
    let job = work::job(&d, &work::this_run(None), &m, NOW).unwrap();
    // It reads the project: a triage-shaped run, which has no web tool.
    assert!(!job.tool_less);
    assert!(
        job.prompt
            .contains("You can read the code; you change nothing.")
    );
    assert!(!job.prompt.contains("Question to start from"));
    for &h in HARNESSES {
        assert!(
            !web_in(
                h,
                HeadlessMode::Triage {
                    schema: &job.schema
                },
                &job.prompt
            ),
            "{:?}",
            h.kind()
        );
    }
    // The offer has no tools at all.
    let offer = opened(EvolveRun::Offer, Some(&owner));
    let job = work::job(&offer, &work::this_run(None), &m, NOW).unwrap();
    assert!(job.tool_less);
    for &h in HARNESSES {
        assert!(
            !web_in(
                h,
                HeadlessMode::Digest {
                    schema: &job.schema
                },
                &job.prompt
            ),
            "{:?}",
            h.kind()
        );
    }
}

#[test]
fn explore_after_a_click_keeps_the_web() {
    let mut d = opened(EvolveRun::Offer, Some(&owner_focus()));
    let mut detail = EvolveDetail::of(&d);
    detail.question = Some("What makes the first install slow?".into());
    detail.write(&mut d);
    let brief = explore_brief(&d, &material(), NOW);
    for &h in HARNESSES {
        assert!(
            web_in(h, HeadlessMode::Research { web: true }, &brief),
            "{:?}",
            h.kind()
        );
    }
}
