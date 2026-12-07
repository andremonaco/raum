use super::*;
use crate::doppel::duty::DAY_MS;
use crate::doppel::duty::{ACTION_DONE, ACTION_DROP};
use crate::doppel::effects::VerdictKind;
use crate::doppel::origin::Origin;
use crate::doppel::select::{SelectInput, rank_work};
use crate::doppel::situation::{Action, Commitment, CommitmentKind};
use crate::doppel::sources::builtin_source;
use crate::doppel::tempo::Pace;

const NOW: u64 = 1_796_385_600_000; // 4 Dec 2026, 12:00 UTC

fn duty(id: &str, kind: DutyKind, subject: &str) -> Duty {
    Duty {
        id: id.into(),
        kind,
        subject: subject.into(),
        state: DutyState::Open,
        next_actor: Actor::Doppel,
        step: ASK_STEP.into(),
        title: format!("Duty {id}"),
        created_at_ms: NOW - 2 * DAY_MS,
        updated_at_ms: NOW - HOUR_MS,
        actor_since_ms: NOW - 2 * DAY_MS,
        origin: Origin::ObservedByCode,
        run_cap: spec(kind).map_or(0, |_| RUNS_PER_DUTY),
        ..Duty::default()
    }
}

fn budget() -> Budget {
    Budget {
        spent: false,
        pace: Pace::Full,
    }
}

fn gate(duty: &Duty) -> GateInput<'_> {
    GateInput {
        duty,
        spec: spec(duty.kind).unwrap(),
        budget: budget(),
        paused: false,
        muted: false,
        session_working: false,
        look_runs_today: 0,
        look_cap: 10,
        strong_runs_today: 0,
        strong_cap: 2,
        research_auto: true,
        step_in_flight: false,
        now_ms: NOW,
    }
}

const MINE: [DutyKind; 5] = [
    DutyKind::Respond,
    DutyKind::Maintain,
    DutyKind::Tidy,
    DutyKind::Evolve,
    DutyKind::Operate,
];

#[test]
fn every_kind_has_a_spec_and_a_registered_source() {
    assert_eq!(KINDS.len(), MINE.len());
    for kind in MINE {
        let spec = spec(kind).unwrap_or_else(|| panic!("{kind:?} has a spec"));
        assert_eq!(spec.kind, kind);
        assert!(
            builtin_source(spec.source).is_some(),
            "{kind:?}: {} is a registered source",
            spec.source
        );
        assert!(work_kind(kind).is_some(), "{kind:?}");
        // The picker lifts what is due; a kind's home is never Due.
        assert_ne!(spec.rung, Rung::Due, "{kind:?}");
        assert!(spec.max_live <= super::super::MAX_LIVE_PER_KIND, "{kind:?}");
        // What a sync opens carries the one number of runs per duty: a duty
        // without runs may not spend at all.
        let new = new_duty(kind, "s:1", "S", NOW).unwrap();
        assert_eq!((new.run_cap, new.step.as_str()), (RUNS_PER_DUTY, ASK_STEP));
        assert_eq!(
            (new.state, new.next_actor),
            (DutyState::Open, Actor::Doppel)
        );
    }
    assert!(new_duty(DutyKind::Condition, "ci:build", "CI", NOW).is_none());
    // Text from outside the project: issues and log lines.
    assert!(spec(DutyKind::Respond).unwrap().outside_text);
    assert!(spec(DutyKind::Operate).unwrap().outside_text);
    assert!(!spec(DutyKind::Maintain).unwrap().outside_text);
    assert_eq!(spec(DutyKind::Tidy).unwrap().rung, Rung::Upkeep);
    assert_eq!(spec(DutyKind::Evolve).unwrap().tier, Tier::Strong);
    // Plan 40's kinds have none, and the engine steps them as before.
    for kind in [
        DutyKind::Verify,
        DutyKind::Condition,
        DutyKind::Fix,
        DutyKind::Decision,
        DutyKind::Other,
    ] {
        assert!(
            spec(kind).is_none() && work_kind(kind).is_none(),
            "{kind:?}"
        );
    }
}

#[test]
fn only_exploring_and_tidying_wait_for_plenty_of_the_budget() {
    // The pace table's promise: from half of the budget on, no exploring
    // and no tidy pass; the other kinds run while a fifth is left.
    for kind in MINE {
        let optional = matches!(kind, DutyKind::Tidy | DutyKind::Evolve);
        assert_eq!(spec(kind).unwrap().optional, optional, "{kind:?}");
    }
    let table = [
        (Pace::Full, true, true),
        (Pace::Saving, true, false),
        (Pace::Low, false, false),
        (Pace::Spent, false, false),
    ];
    let respond = spec(DutyKind::Respond).unwrap();
    let tidy = spec(DutyKind::Tidy).unwrap();
    for (pace, routine, optional) in table {
        let b = Budget { spent: false, pace };
        assert_eq!(budget_allows(respond, b), routine, "routine at {pace:?}");
        assert_eq!(budget_allows(tidy, b), optional, "optional at {pace:?}");
    }
    // A spent dollar budget stops every kind, whatever the pace says.
    for kind in MINE {
        let spent = Budget {
            spent: true,
            pace: Pace::Full,
        };
        assert!(!budget_allows(spec(kind).unwrap(), spent), "{kind:?}");
    }
}

#[test]
fn the_budget_bounds_every_paid_step_and_it_waits_an_hour() {
    for kind in MINE {
        let mut d = duty("d1", kind, "s:1");
        if kind == DutyKind::Evolve {
            d.detail = serde_json::json!({"run": "strong"});
        }
        assert_eq!(step_gate(&gate(&d)), Ok(()), "{kind:?}");
        for budget in [
            Budget {
                spent: true,
                pace: Pace::Full,
            },
            Budget {
                spent: false,
                pace: Pace::Spent,
            },
            Budget {
                spent: false,
                pace: Pace::Low,
            },
        ] {
            let deferral = step_gate(&GateInput { budget, ..gate(&d) }).unwrap_err();
            assert_eq!(
                deferral,
                Deferral {
                    why: BUDGET_WAIT.into(),
                    retry_at_ms: Some(NOW + HOUR_MS),
                    block: false,
                },
                "{kind:?} at {budget:?}"
            );
        }
    }

    // Written once: the next try, and the why as evidence, never twice in
    // a row.
    let d = duty("d1", DutyKind::Respond, "issue:12");
    let spent = Budget {
        spent: true,
        pace: Pace::Spent,
    };
    let deferral = step_gate(&GateInput {
        budget: spent,
        ..gate(&d)
    })
    .unwrap_err();
    let mut written = d.clone();
    assert!(apply_deferral(&mut written, &deferral, NOW));
    assert!(apply_deferral(&mut written, &deferral, NOW + 1));
    assert_eq!(written.retry_at_ms, Some(NOW + HOUR_MS));
    assert_eq!(written.state, DutyState::Open);
    // The line reads "waiting for the budget" from this.
    assert_eq!(written.result.as_deref(), Some(BUDGET_WAIT));
    assert_eq!(
        written
            .evidence
            .iter()
            .filter(|e| e.text == BUDGET_WAIT)
            .count(),
        1
    );
    // No longer wanted until then.
    assert!(!wants_step(&written, NOW));
    assert!(wants_step(&written, NOW + HOUR_MS));

    // The other waits are an hour too.
    let later = |g: GateInput<'_>| step_gate(&g).unwrap_err();
    let its_share = later(GateInput {
        look_runs_today: 10,
        ..gate(&d)
    });
    assert_eq!(
        (its_share.why.as_str(), its_share.retry_at_ms),
        ("Had its share today", Some(NOW + HOUR_MS))
    );
    // Another wait, or a failed run, no longer says it waits for the
    // budget.
    let mut other = written.clone();
    assert!(apply_deferral(&mut other, &its_share, NOW + HOUR_MS));
    assert_eq!(other.result, None);
    let mut failed = written.clone();
    step_failed(&mut failed, "codex timed out", NOW + HOUR_MS);
    assert_eq!(failed.result, None);
    let working = later(GateInput {
        session_working: true,
        ..gate(&d)
    });
    assert_eq!(
        (working.why.as_str(), working.retry_at_ms),
        ("You are working in this project", Some(NOW + HOUR_MS))
    );
    // A stronger step counts against the stronger runs, not the looks.
    let mut evolve = duty("d3", DutyKind::Evolve, "explore:ab:2026-12-04");
    evolve.detail = serde_json::json!({"run": "strong"});
    assert_eq!(
        step_gate(&GateInput {
            look_runs_today: 10,
            ..gate(&evolve)
        }),
        Ok(())
    );
    assert!(
        step_gate(&GateInput {
            strong_runs_today: 2,
            ..gate(&evolve)
        })
        .is_err()
    );
}

#[test]
fn a_duty_never_starts_past_its_runs_or_three_tries() {
    let mut d = duty("d1", DutyKind::Respond, "issue:12");
    d.runs = RUNS_PER_DUTY - 1;
    assert_eq!(step_gate(&gate(&d)), Ok(()));
    d.runs = RUNS_PER_DUTY;
    let refused = step_gate(&gate(&d)).unwrap_err();
    assert_eq!(
        refused,
        Deferral {
            why: "Had its share; waiting for you.".into(),
            retry_at_ms: None,
            block: true,
        }
    );
    let mut written = d.clone();
    assert!(apply_deferral(&mut written, &refused, NOW));
    assert_eq!(
        (written.state, written.next_actor),
        (DutyState::Blocked, Actor::Developer)
    );
    assert_eq!(
        written.result.as_deref(),
        Some("Had its share; waiting for you.")
    );
    assert!(!wants_step(&written, NOW + DAY_MS));
    // An older row keeps the runs it was opened with; one without any may
    // not spend at all.
    let mut older = duty("d2", DutyKind::Tidy, "tidy:2026-12-01");
    older.run_cap = 2;
    older.runs = 2;
    assert!(step_gate(&gate(&older)).unwrap_err().block);
    older.run_cap = 0;
    older.runs = 0;
    assert!(step_gate(&gate(&older)).unwrap_err().block);
    // What a step cost earlier does not stop it: the budget does.
    let mut costly = duty("d4", DutyKind::Maintain, "update:serde");
    costly.spent_micros = 5_000_000;
    costly.cost_cap_micros = 250_000;
    assert_eq!(step_gate(&gate(&costly)), Ok(()));
    // Three failed tries stop it too, and say so.
    let mut failing = duty("d3", DutyKind::Respond, "issue:14");
    for at in 0..3 {
        step_failed(&mut failing, "codex timed out", NOW + at);
    }
    assert_eq!(failing.attempts, 3);
    assert!(failing.retry_at_ms.is_some_and(|t| t > NOW));
    let tried = step_gate(&gate(&failing)).unwrap_err();
    assert_eq!(tried.why, "Tried three times; waiting for you.");
    assert!(tried.block);
}

#[test]
fn a_pause_a_mute_or_a_step_in_flight_writes_nothing() {
    let d = duty("d1", DutyKind::Respond, "issue:12");
    for g in [
        GateInput {
            paused: true,
            ..gate(&d)
        },
        GateInput {
            muted: true,
            ..gate(&d)
        },
        GateInput {
            step_in_flight: true,
            ..gate(&d)
        },
    ] {
        let skip = step_gate(&g).unwrap_err();
        assert!(!skip.block && skip.retry_at_ms.is_none(), "{skip:?}");
        let mut written = d.clone();
        assert!(!apply_deferral(&mut written, &skip, NOW));
        assert_eq!(written, d);
    }
}

#[test]
fn an_unknown_kind_row_is_left_alone() {
    // An older raum reading a row a newer one wrote.
    let row = serde_json::json!({
        "id": "d1",
        "kind": "someday",
        "subject": "someday:1",
        "state": "open",
        "nextActor": "doppel",
        "step": ASK_STEP,
    });
    let read: Duty = serde_json::from_value(row).unwrap();
    assert_eq!(read.kind, DutyKind::Other);
    assert!(spec(read.kind).is_none());
    assert!(!wants_step(&read, NOW));
    assert!(candidates(std::slice::from_ref(&read), &Situation::default(), NOW).is_empty());
    assert!(job(&read, &this_run(None), &Material::None, NOW).is_none());
    let mut kept = read.clone();
    assert!(
        apply_answer(
            &mut kept,
            &serde_json::json!({"summary": "x"}),
            &Material::None,
            NOW
        )
        .is_err()
    );
    assert_eq!(kept, read);
    assert!(read.actions().is_empty());
    assert!(!covers(&read, "someday:1x", "") && followed_by(&[read], "x", "").is_none());
}

#[test]
fn my_kinds_recur_stand_and_cover_as_specified() {
    for kind in MINE {
        let recurs = matches!(
            kind,
            DutyKind::Respond | DutyKind::Maintain | DutyKind::Operate
        );
        assert_eq!(kind.recurs(), recurs, "{kind:?} recurs");
        assert_eq!(kind.standing(), kind == DutyKind::Operate, "{kind:?}");
        assert_eq!(
            kind.covers_standing(),
            kind == DutyKind::Maintain,
            "{kind:?}"
        );
    }
    // The ⋯ entries: an error in a log can be neither done nor dropped
    // (P6.5b gives it its own: investigate and fix, and examples when it
    // is one signature).
    let operate = duty("d1", DutyKind::Operate, "logs:web:ab12");
    assert_eq!(
        operate.actions(),
        [operate::ACTION_INVESTIGATE, operate::ACTION_FIX]
    );
    assert!(!operate.actions().contains(&ACTION_DONE));
    assert!(!operate.actions().contains(&ACTION_DROP));
    assert_eq!(
        operate.settle_refusal(),
        "An error closes when the logs stop showing it."
    );
    let respond = duty("d2", DutyKind::Respond, "issue:12");
    assert_eq!(
        respond.actions(),
        [
            respond::ACTION_INVESTIGATE,
            respond::ACTION_FIX,
            respond::ACTION_SCHEDULE,
            ACTION_DONE,
            ACTION_DROP
        ]
    );
    assert_eq!(respond.settle_refusal(), "That is not offered here.");
    assert_eq!(
        duty("d3", DutyKind::Tidy, "tidy:2026-12-04").actions(),
        [ACTION_DROP]
    );
    let mut settled = respond.clone();
    settled.state = DutyState::Done;
    assert!(settled.actions().is_empty());

    // A maintain duty stands in for the alert it fixes; the alert still
    // keeps "all clear" away.
    let alert = Duty {
        id: "c1".into(),
        kind: DutyKind::Condition,
        subject: "security_alerts:7".into(),
        state: DutyState::Open,
        ..Duty::default()
    };
    let mut update = duty("d4", DutyKind::Maintain, "update:openssl");
    update.anchor.keys = vec!["security_alerts:7".into()];
    let covered = super::super::covering(&[alert, update]);
    assert_eq!(covered.get("c1").map(String::as_str), Some("d4"));

    // Their tells are their own: the engine's rules never fire for them.
    let mut due = duty("d5", DutyKind::Tidy, "tidy:2026-12-04");
    due.due_ms = Some(NOW + HOUR_MS);
    assert_eq!(super::super::tell(None, &due, NOW), None);
}

#[test]
fn candidates_keep_the_duty_id_kind_rung_and_age() {
    let mut respond = duty("d1", DutyKind::Respond, "issue:12");
    respond.title = "#12 “Crash on resize”".into();
    respond.due_ms = Some(NOW + 3 * DAY_MS);
    let maintain = duty("d2", DutyKind::Maintain, "update:serde");
    let tidy = duty("d3", DutyKind::Tidy, "tidy:2026-12-04");
    let evolve = duty("d4", DutyKind::Evolve, "explore:ab:2026-12-04");
    let operate = duty("d5", DutyKind::Operate, "logs:web:ab12");
    let mut later = duty("d6", DutyKind::Respond, "issue:13");
    later.retry_at_ms = Some(NOW + HOUR_MS);
    let mut waiting = duty("d7", DutyKind::Respond, "issue:14");
    waiting.state = DutyState::Waiting;
    let mut answered = duty("d8", DutyKind::Respond, "issue:15");
    answered.step = "answered".into();
    let mut verify = duty("d9", DutyKind::Verify, "verify:/w@abc#e2e");
    verify.step = ASK_STEP.into();
    let all = [
        respond.clone(),
        maintain,
        tidy,
        evolve,
        operate,
        later,
        waiting,
        answered,
        verify,
    ];
    let got = candidates(&all, &Situation::default(), NOW);
    let ids: Vec<&str> = got.iter().map(|c| c.duty_id.as_str()).collect();
    assert_eq!(ids, ["d1", "d2", "d3", "d4", "d5"]);
    let homes = [
        (Rung::Demand, WorkKind::Respond),
        (Rung::Demand, WorkKind::Maintain),
        (Rung::Upkeep, WorkKind::Tidy),
        (Rung::Focus, WorkKind::Evolve),
        (Rung::Demand, WorkKind::Operate),
    ];
    for (c, (rung, kind)) in got.iter().zip(homes) {
        assert_eq!((c.rung, c.kind), (rung, kind), "{}", c.duty_id);
        assert_eq!(c.since_ms, NOW - 2 * DAY_MS, "{}", c.duty_id);
        assert!(!c.because.is_empty() && !c.reason.is_empty());
    }
    assert_eq!(got[0].due_ms, Some(NOW + 3 * DAY_MS));
    assert_eq!(
        got[0].reason,
        "#12 “Crash on resize” has waited 2d for an answer from you"
    );
    assert_eq!(
        got[0].because,
        "#12 “Crash on resize” has waited 2d for an answer from the developer"
    );

    // A promise about the issue makes it a commitment.
    let situation = Situation {
        commitments: vec![Commitment {
            id: "promise:abc123".into(),
            kind: CommitmentKind::Promise,
            subject: "answer #12".into(),
            at_ms: NOW - DAY_MS,
            due_ms: Some(NOW + 3 * DAY_MS),
            about: Some("issue:12".into()),
            ..Commitment::default()
        }],
        ..Situation::default()
    };
    let lifted = candidates(std::slice::from_ref(&respond), &situation, NOW);
    assert_eq!(lifted[0].rung, Rung::Commitment);
}

#[test]
fn a_step_prompt_opens_with_the_selection_block() {
    let respond = duty("d1", DutyKind::Respond, "issue:12");
    let ranked = rank_work(&SelectInput {
        now_ms: NOW,
        utc_offset_minutes: 0,
        duties: &candidates(std::slice::from_ref(&respond), &Situation::default(), NOW),
        live_duty_subjects: &[],
        situation: &Situation::default(),
        signals: &[],
        owner_focus_gap_ms: DAY_MS,
    });
    assert_eq!(
        ranked[0].action,
        Action::DutyStep {
            duty_id: "d1".into()
        }
    );
    let opening = this_run(Some(&ranked[0]));
    assert_eq!(
        opening,
        "# This run\nThis run: help someone who is waiting, because Duty d1 has waited 2d for \
         an answer from the developer.\nSomeone is waiting on the developer or the project. \
         Judge what would unblock them.\nIf nothing is worth doing for it, that is a complete \
         answer.\n"
    );
    let issue = Material::Issue(Box::default());
    let step = job(&respond, &opening, &issue, NOW).unwrap();
    assert!(step.prompt.starts_with(&opening));
    // Every step with no tools until its kind says otherwise.
    assert!(step.tool_less);
    // A click has no selection.
    let clicked = job(&respond, &this_run(None), &issue, NOW).unwrap();
    assert!(
        clicked
            .prompt
            .starts_with("# This run\nThe developer asked for this.\n")
    );
    assert!(DUTY_SYSTEM_PROMPT.starts_with(crate::doppel::prompt::IDENTITY));
}

#[test]
fn an_answer_is_counted_and_only_taken_with_its_kinds_material() {
    // Every kind has its own step: shown another kind's material, or none,
    // the answer is not taken and nothing is written.
    let mut d = duty("d1", DutyKind::Evolve, "explore:ab:2026-12-04");
    let before = d.clone();
    for material in [Material::None, Material::Tidy(Box::default())] {
        let answer = serde_json::json!({"summary": "x", "findings": [], "nothing": "y"});
        assert!(apply_answer(&mut d, &answer, &material, NOW).is_err());
        assert!(job(&d, &this_run(None), &material, NOW).is_none());
    }
    assert_eq!(d, before);
    count_run(&mut d, 1_500);
    count_run(&mut d, 500);
    assert_eq!((d.runs, d.spent_micros), (2, 2_000));
    assert!(still_asking(&d));
    // A failed try is counted, redacted and kept short, and waits.
    let long = format!("token ghp_{} {}", "a".repeat(36), "word ".repeat(200));
    step_failed(&mut d, &long, NOW);
    let kept = &d.evidence.last().unwrap().text;
    assert!(!kept.contains("ghp_") && kept.chars().count() <= MAX_SUMMARY_CHARS + 30);
    assert_eq!(d.attempts, 1);
    assert!(!wants_step(&d, NOW));
    assert!(wants_step(&d, NOW + DAY_MS));
    // Moved on by a click while it ran: a late answer is not taken.
    d.step = evolve::STEP_EXPLORING.into();
    assert!(!still_asking(&d));
}

#[test]
fn facts_a_duty_follows_are_matched_by_subject() {
    let issue = duty("d1", DutyKind::Respond, "issue:12");
    let update = duty("d2", DutyKind::Maintain, "update:serde");
    let grouped = duty("d3", DutyKind::Maintain, "update:pr-31");
    let log = duty("d4", DutyKind::Operate, "logs:web:ab12");
    let issues = "#12 Crash on resize — https://x/12\n#7 Docs typo";
    assert!(covers(&issue, "issues:open", issues));
    assert!(!covers(&issue, "issues:open", "#120 Other — #121 more"));
    assert!(!covers(&issue, "ci:main", issues));
    let bump = "#31 Bump serde from 1.0 to 2.0 — checks FAILING";
    assert!(covers(&update, "dependabot_prs:open", bump));
    assert!(covers(
        &update,
        "security_alerts:4",
        "high severity vulnerability in `serde`: x"
    ));
    assert!(!covers(
        &update,
        "dependabot_prs:open",
        "#32 Bump serde_json from 1.0 to 1.1"
    ));
    assert!(covers(&grouped, "dependabot_prs:open", bump));
    assert!(!covers(&grouped, "issues:open", bump));
    assert!(covers(&log, "logs:web:ab12", ""));
    assert!(!covers(&log, "logs:web:cd34", ""));
    // Its own keys count, whatever the text.
    let mut anchored = duty("d5", DutyKind::Maintain, "update:openssl");
    anchored.anchor.keys = vec!["security_alerts:9".into()];
    assert!(covers(&anchored, "security_alerts:9", ""));

    let mut settled = duty("d6", DutyKind::Respond, "issue:7");
    settled.state = DutyState::Done;
    let all = [issue, update, grouped, log, settled];
    assert_eq!(
        followed_by(&all, "issues:open", issues).as_deref(),
        Some("d1")
    );
    // An unrelated fact is followed by nobody, and a settled duty follows
    // nothing.
    assert_eq!(followed_by(&all, "ci:main", "CI failing on main"), None);
    assert_eq!(followed_by(&all, "issues:open", "#7 Docs typo"), None);
}

/// The frontend reads a budget wait from the duty's result by exact text
/// (`DOPPEL_BUDGET_WAIT` in `frontend/src/lib/doppel.ts`); both must say the
/// same, or the duty's line stops saying until when it waits.
#[test]
fn the_budget_wait_is_the_text_the_frontend_reads() {
    let ts = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../frontend/src/lib/doppel.ts"
    ))
    .expect("frontend/src/lib/doppel.ts");
    assert!(
        ts.contains(&format!(
            "export const DOPPEL_BUDGET_WAIT = \"{BUDGET_WAIT}\";"
        )),
        "DOPPEL_BUDGET_WAIT in doppel.ts must equal duty::work::BUDGET_WAIT"
    );
}

// ---- replies (P6.9) -------------------------------------------------------

/// A dependency update waiting on the developer with doppel's proposal.
fn proposed() -> Duty {
    let mut d = duty("d1", DutyKind::Maintain, "update:serde");
    d.state = DutyState::Waiting;
    d.next_actor = Actor::Developer;
    d.step = "decided".into();
    d.result = Some("I suggest merging it.".into());
    d.runs = 1;
    d.spent_micros = 4_000;
    d
}

#[test]
fn a_reply_agreed_stands_as_the_developers() {
    let mut d = proposed();
    assert!(apply_reply(&mut d, VerdictKind::Agreed, None, NOW));
    assert_eq!(d.state, DutyState::Waiting);
    assert_eq!(d.result.as_deref(), Some("I suggest merging it."));
    let said = d.evidence.last().unwrap();
    assert_eq!(said.source, EvidenceSource::Developer);
    assert_eq!(said.text, "You agreed: I suggest merging it.");
    // Nothing was proposed to them: nothing to agree with.
    let mut asking = duty("d2", DutyKind::Maintain, "update:tokio");
    assert!(!apply_reply(&mut asking, VerdictKind::Agreed, None, NOW));
}

#[test]
fn a_reply_wrong_opens_it_again_with_the_correction() {
    let mut d = proposed();
    let token = format!("ghp_{}", "a".repeat(36));
    let text = format!("it breaks the build, see {token}");
    assert!(apply_reply(&mut d, VerdictKind::Wrong, Some(&text), NOW));
    assert_eq!(
        (d.state, d.next_actor, d.step.as_str()),
        (DutyState::Open, Actor::Doppel, ASK_STEP)
    );
    let said = d.evidence.last().unwrap();
    assert_eq!(said.source, EvidenceSource::Developer);
    assert!(
        said.text
            .starts_with("You said this is wrong: it breaks the build")
    );
    assert!(!said.text.contains("ghp_"));
    // It waits for the picker and the gate like any other step.
    assert!(wants_step(&d, NOW));
}

#[test]
fn a_reply_not_wanted_drops_it_where_it_may() {
    let mut d = proposed();
    assert!(apply_reply(&mut d, VerdictKind::NotWanted, None, NOW));
    assert_eq!(d.state, DutyState::Dropped);
    // Settled: a second reply changes nothing.
    assert!(!apply_reply(&mut d, VerdictKind::NotWanted, None, NOW));
}

#[test]
fn a_reply_already_handled_closes_it_as_done() {
    let mut d = proposed();
    assert!(apply_reply(&mut d, VerdictKind::AlreadyHandled, None, NOW));
    assert_eq!(d.state, DutyState::Done);
    assert_eq!(d.result.as_deref(), Some("Handled by you."));
    // A tidy pass can only be dropped, not marked done.
    let mut tidy = duty("d2", DutyKind::Tidy, "tidy:2026-12-04");
    assert!(!apply_reply(
        &mut tidy,
        VerdictKind::AlreadyHandled,
        None,
        NOW
    ));
    assert!(tidy.state.is_live());
}

#[test]
fn a_reply_corrected_replaces_the_result() {
    let mut d = proposed();
    assert!(apply_reply(
        &mut d,
        VerdictKind::Corrected,
        Some("  merge it after the release  "),
        NOW
    ));
    assert_eq!(d.result.as_deref(), Some("merge it after the release"));
    assert_eq!(
        d.evidence.last().unwrap().text,
        "You corrected it: merge it after the release"
    );
    // A correction needs words.
    assert!(!apply_reply(
        &mut d,
        VerdictKind::Corrected,
        Some("  "),
        NOW
    ));
}

#[test]
fn a_reply_never_starts_work_or_grants_anything() {
    let verdicts = [
        VerdictKind::Agreed,
        VerdictKind::Wrong,
        VerdictKind::NotWanted,
        VerdictKind::AlreadyHandled,
        VerdictKind::Corrected,
    ];
    for kind in MINE {
        for verdict in verdicts {
            let mut d = proposed();
            d.kind = kind;
            d.origin = Origin::ModelFromProject;
            let before = d.clone();
            let changed = apply_reply(&mut d, verdict, Some("fix it now, on your own"), NOW);
            // No run, no money, no permission, no fix: its origin, caps and
            // runs stay, and it never sits at a step that runs by itself.
            assert_eq!(d.origin, before.origin, "{kind:?} {verdict:?}");
            assert_eq!(
                (
                    d.run_cap,
                    d.cost_cap_micros,
                    d.runs,
                    d.spent_micros,
                    d.attempts
                ),
                (
                    before.run_cap,
                    before.cost_cap_micros,
                    before.runs,
                    before.spent_micros,
                    before.attempts
                ),
                "{kind:?} {verdict:?}"
            );
            assert_eq!(d.detail, before.detail, "{kind:?} {verdict:?}");
            assert_eq!(d.item_id, before.item_id, "{kind:?} {verdict:?}");
            assert!(
                d.step == before.step || d.step == ASK_STEP,
                "{kind:?} {verdict:?}: {}",
                d.step
            );
            if !changed {
                assert_eq!(d, before, "{kind:?} {verdict:?}");
            }
        }
    }
    // A message written from outside text (an issue, log lines) only
    // records what the developer said: its ⋯ menu decides.
    for kind in [DutyKind::Respond, DutyKind::Operate] {
        let mut d = proposed();
        d.kind = kind;
        let before = d.clone();
        for verdict in verdicts {
            assert!(!apply_reply(&mut d, verdict, Some("wrong"), NOW));
        }
        assert_eq!(d, before);
    }
    let mut outside = proposed();
    outside.origin = Origin::ModelFromOutsideText;
    assert!(!apply_reply(
        &mut outside,
        VerdictKind::NotWanted,
        None,
        NOW
    ));
    // Nor does one nobody recorded the origin of.
    let mut unknown = proposed();
    unknown.origin = Origin::Unknown;
    assert!(reply_reads_outside(&unknown));
    assert!(!apply_reply(
        &mut unknown,
        VerdictKind::NotWanted,
        None,
        NOW
    ));
    let mut clicked = proposed();
    clicked.kind = DutyKind::Evolve;
    clicked.detail = serde_json::json!({"clicked": true});
    assert!(!apply_reply(
        &mut clicked,
        VerdictKind::NotWanted,
        None,
        NOW
    ));
}
