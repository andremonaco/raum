use super::*;

const NOW: u64 = 1_796_000_000_000;

fn duty(id: &str, kind: DutyKind, state: DutyState) -> Duty {
    Duty {
        id: id.into(),
        kind,
        subject: format!("{}:{id}", kind.as_str()),
        state,
        title: format!("Duty {id}"),
        created_at_ms: NOW - HOUR_MS,
        updated_at_ms: NOW - HOUR_MS,
        origin: Origin::ObservedByCode,
        ..Duty::default()
    }
}

fn rev(head: &str, dirty: bool) -> Revision {
    Revision {
        branch: "main".into(),
        head: head.into(),
        dirty,
    }
}

#[test]
fn two_checks_one_turn_are_two_subjects() {
    let r = rev("abc1234def", false);
    let a = verify_subject("/w/app", Some(&r), &check_key("cargo test"));
    let b = verify_subject("/w/app", Some(&r), &check_key("the e2e suite"));
    assert_ne!(a, b);
    assert_eq!(a, "verify:/w/app@abc1234def#cargo test");
    assert_eq!(b, "verify:/w/app@abc1234def#e2e");
    // Outside git the revision is unknown, but still one per check.
    assert_eq!(
        verify_subject("/w/app", None, "e2e"),
        "verify:/w/app@unknown#e2e"
    );
}

#[test]
fn same_check_other_revision_is_a_new_subject() {
    let key = check_key("cargo test");
    let first = verify_subject("/w/app", Some(&rev("aaa", false)), &key);
    let later = verify_subject("/w/app", Some(&rev("bbb", false)), &key);
    let dirty = verify_subject("/w/app", Some(&rev("aaa", true)), &key);
    let elsewhere = verify_subject("/w/other", Some(&rev("aaa", false)), &key);
    assert_ne!(first, later);
    assert_ne!(first, dirty);
    assert!(dirty.contains("@aaa+dirty#"));
    assert_ne!(first, elsewhere);
}

#[test]
fn check_key_normalises() {
    assert_eq!(check_key("The E2E tests"), "e2e");
    assert_eq!(check_key("e2e"), "e2e");
    assert_eq!(check_key("the e2e suite"), "e2e");
    assert_eq!(check_key("cargo test"), "cargo test");
    assert_eq!(check_key("`cargo test`"), "cargo test");
    assert_eq!(check_key("  bun   run test:e2e "), "bun run test:e2e");
    assert_eq!(
        check_key("cargo test --workspace"),
        "cargo test --workspace"
    );
    // A word alone is never dropped.
    assert_eq!(check_key("tests"), "tests");
    assert_eq!(check_key("the tests"), "tests");
    assert_eq!(check_key("Lint checks"), "lint");
    let long = check_key(&"x".repeat(200));
    assert_eq!(long.chars().count(), 60);
}

#[test]
fn verify_turn_replay_is_ignored() {
    let mut d = duty("d1", DutyKind::Verify, DutyState::Open);
    d.evidence.push(Evidence {
        source: EvidenceSource::Model,
        claim: Some(format!("{}cargo test", claim_prefix("s1", 41))),
        ..Evidence::default()
    });
    let duties = vec![d];
    // The same turn, its check worded differently this time: skipped.
    assert!(turn_claimed(&duties, "s1", 41));
    // Another turn of the session, or the same seq in another session, is not.
    assert!(!turn_claimed(&duties, "s1", 42));
    assert!(!turn_claimed(&duties, "s2", 41));
    // `s1#4` is not a prefix of `s1#41#…`.
    assert!(!turn_claimed(&duties, "s1", 4));
    // Only verify rows count.
    let mut other = duties[0].clone();
    other.kind = DutyKind::Fix;
    assert!(!turn_claimed(&[other], "s1", 41));
}

#[test]
fn candidate_copies_id_due_and_age() {
    let mut d = duty("d7", DutyKind::Verify, DutyState::Open);
    d.due_ms = Some(NOW + DAY_MS);
    d.created_at_ms = NOW - 3 * DAY_MS;
    let c = d.candidate(
        Rung::Demand,
        WorkKind::Respond,
        "issue #12 waits".into(),
        "issue #12 waits for the developer".into(),
    );
    assert_eq!(c.duty_id, "d7");
    assert_eq!(c.due_ms, Some(NOW + DAY_MS));
    assert_eq!(c.since_ms, NOW - 3 * DAY_MS);
    assert_eq!(c.rung, Rung::Demand);
    assert_eq!(c.kind, WorkKind::Respond);
    assert_eq!(c.reason, "issue #12 waits");
    assert_eq!(c.because, "issue #12 waits for the developer");
}

#[test]
fn parse_revision_reads_branch_head_dirty() {
    let clean = "# branch.oid 0123456789abcdef\n# branch.head main\n# branch.upstream origin/main\n# branch.ab +0 -0\n";
    assert_eq!(
        parse_revision(clean),
        Some(Revision {
            branch: "main".into(),
            head: "0123456789abcdef".into(),
            dirty: false,
        })
    );
    let dirty = format!("{clean}1 .M N... 100644 100644 100644 aaa bbb src/lib.rs\n");
    assert!(parse_revision(&dirty).unwrap().dirty);
    let untracked = format!("{clean}? notes.txt\n");
    assert!(parse_revision(&untracked).unwrap().dirty);
    let detached = "# branch.oid 0123456789abcdef\n# branch.head (detached)\n";
    let r = parse_revision(detached).unwrap();
    assert_eq!(r.branch, "");
    assert_eq!(r.short(), "0123456");
    let initial = "# branch.oid (initial)\n# branch.head main\n? new.txt\n";
    assert_eq!(parse_revision(initial), None);
    assert_eq!(parse_revision(""), None);
}

#[test]
fn unknown_evidence_source_loads_as_code() {
    let e: Evidence =
        serde_json::from_str(r#"{"source":"telemetry","atMs":5,"text":"seen"}"#).unwrap();
    assert_eq!(e.source, EvidenceSource::Code);
    assert_eq!(e.at_ms, 5);
    // And a duty of a kind this build does not know loads as `other`.
    let d: Duty =
        serde_json::from_str(r#"{"id":"d1","kind":"not_yet_known","state":"waiting"}"#).unwrap();
    assert_eq!(d.kind, DutyKind::Other);
    assert_eq!(d.state, DutyState::Waiting);
    // What is written reads back as written.
    let mut full = duty("d2", DutyKind::Fix, DutyState::Blocked);
    full.evidence.push(Evidence {
        source: EvidenceSource::Deployment,
        revision: Some("abc".into()),
        at_ms: 9,
        text: "deployed".into(),
        url: Some("https://example.test/d".into()),
        claim: None,
    });
    full.detail = serde_json::json!({"n": 1});
    let back: Duty = serde_json::from_str(&serde_json::to_string(&full).unwrap()).unwrap();
    assert_eq!(back, full);
}

#[test]
fn actions_by_kind() {
    for kind in [DutyKind::Verify, DutyKind::Fix, DutyKind::Decision] {
        assert_eq!(
            duty("d", kind, DutyState::Blocked).actions(),
            vec![ACTION_DONE, ACTION_DROP],
            "{kind:?}"
        );
        assert!(duty("d", kind, DutyState::Done).actions().is_empty());
        assert!(duty("d", kind, DutyState::Dropped).actions().is_empty());
    }
    let condition = duty("c", DutyKind::Condition, DutyState::Open);
    assert!(condition.actions().is_empty());
    assert_eq!(
        condition.settle_refusal(),
        "A failure closes when it is no longer reported."
    );
    assert!(
        duty("o", DutyKind::Other, DutyState::Open)
            .actions()
            .is_empty()
    );
}

#[test]
fn a_view_carries_what_the_chat_menu_needs() {
    // An error a log target showed: Show examples asks for its target and
    // signature.
    let mut op = duty("o", DutyKind::Operate, DutyState::Open);
    op.detail = serde_json::json!({"target": "t1", "sig": "TypeError@src/api/user.ts:88"});
    let v = op.view(NOW, None);
    assert_eq!(v.target.as_deref(), Some("t1"));
    assert_eq!(v.sig.as_deref(), Some("TypeError@src/api/user.ts:88"));
    assert_eq!(v.actions, ["investigate", "samples", "fix"]);
    assert!(v.standing);
    // A judged tidy pass: one cleanup per proposal, by title, in order.
    let mut tidy = duty("t", DutyKind::Tidy, DutyState::Waiting);
    tidy.step = tidy::STEP_JUDGED.into();
    tidy.detail = serde_json::json!({"proposals": [
        {"title": "Remove unused serde_yaml", "findings": ["f1"]},
        {"title": "Delete 3 dead parse helpers", "findings": ["f2"]},
    ]});
    let v = tidy.view(NOW, None);
    assert_eq!(
        v.cleanups,
        ["Remove unused serde_yaml", "Delete 3 dead parse helpers"]
    );
    assert!(v.actions.contains(&tidy::ACTION_CLEANUP));
    // Settled, or another kind: none of it, and none in the JSON.
    tidy.state = DutyState::Done;
    assert!(tidy.view(NOW, None).cleanups.is_empty());
    let json = serde_json::to_value(duty("m", DutyKind::Maintain, DutyState::Open).view(NOW, None))
        .unwrap();
    for key in ["target", "sig", "cleanups"] {
        assert!(json.get(key).is_none(), "{key}");
    }
}

#[test]
fn covering_maps_standing_to_cover() {
    let condition = duty("c1", DutyKind::Condition, DutyState::Open);
    let other_condition = duty("c2", DutyKind::Condition, DutyState::Open);
    let mut cover = duty("f1", DutyKind::Fix, DutyState::Waiting);
    cover.anchor.keys = vec![condition.subject.clone()];
    let mut settled_cover = duty("f2", DutyKind::Fix, DutyState::Done);
    settled_cover.anchor.keys = vec![other_condition.subject.clone()];
    let duties = vec![condition, other_condition, cover, settled_cover];

    // No kind here covers a standing duty.
    assert!(covering(&duties).is_empty());
    // With one that does (the work plan's maintain), only a live cover that
    // names the subject counts.
    let map = covering_by(&duties, |k| k == DutyKind::Fix);
    assert_eq!(map.len(), 1);
    assert_eq!(map.get("c1").map(String::as_str), Some("f1"));

    let view = duties[0].view(NOW, map.get("c1").cloned());
    assert!(view.standing);
    assert_eq!(view.covered_by.as_deref(), Some("f1"));
    assert!(!duties[2].view(NOW, None).standing);
}

#[test]
fn tell_only_when_developer_blocked_or_due() {
    let open = duty("d", DutyKind::Verify, DutyState::Open);
    let mut blocked = open.clone();
    blocked.state = DutyState::Blocked;
    blocked.next_actor = Actor::Developer;
    blocked.result = Some("No CI workflow is known to run e2e.".into());

    let t = tell(Some(&open), &blocked, NOW).expect("a tell");
    assert_eq!(t.text, "Duty d. No CI workflow is known to run e2e.");
    assert!(!t.urgent);
    assert_eq!(t.duty_id, "d");
    // Opened blocked: also a tell.
    assert!(tell(None, &blocked, NOW).is_some());
    // Already blocked on the developer before: no repeat.
    assert_eq!(tell(Some(&blocked), &blocked, NOW), None);
    // Waiting, or blocked on someone else: nothing.
    let mut waiting = open.clone();
    waiting.state = DutyState::Waiting;
    waiting.next_actor = Actor::Outside;
    assert_eq!(tell(Some(&open), &waiting, NOW), None);
    let mut blocked_agent = blocked.clone();
    blocked_agent.next_actor = Actor::Agent;
    assert_eq!(tell(Some(&open), &blocked_agent, NOW), None);
    // Conditions and decisions never tell.
    for kind in [DutyKind::Condition, DutyKind::Decision] {
        let mut b = blocked.clone();
        b.kind = kind;
        b.due_ms = Some(NOW);
        assert_eq!(tell(None, &b, NOW), None, "{kind:?}");
    }
}

#[test]
fn tell_urgent_once_within_horizon() {
    let mut d = duty("d", DutyKind::Fix, DutyState::Open);
    d.due_ms = Some(NOW + DUE_HORIZON_MS + 1);
    assert_eq!(tell(Some(&d), &d, NOW), None);
    d.due_ms = Some(NOW + DUE_HORIZON_MS);
    let t = tell(Some(&d), &d, NOW).expect("due soon");
    assert!(t.urgent);
    assert_eq!(t.text, "Duty d.");
    // Once told, never again.
    d.notified_at_ms = Some(NOW);
    assert_eq!(tell(Some(&d), &d, NOW), None);
    // A settled duty is not due.
    d.notified_at_ms = None;
    d.state = DutyState::Done;
    assert_eq!(tell(None, &d, NOW), None);
}

fn capped(cost_cap_micros: u64, run_cap: u32) -> Duty {
    Duty {
        cost_cap_micros,
        run_cap,
        ..duty("p", DutyKind::Fix, DutyState::Open)
    }
}

fn budget(pace: Pace, spent: bool) -> Budget {
    Budget {
        spent,
        pace,
        frees_at_ms: Some(NOW + HOUR_MS),
    }
}

fn paid(estimate_micros: Option<u64>, need: PaceNeed) -> Option<Paid> {
    Some(Paid {
        estimate_micros,
        need,
    })
}

#[test]
fn spend_gate_free_step_goes_when_spent() {
    // Even a duty that may not spend runs its free steps (git, gh).
    let d = capped(0, 0);
    assert_eq!(
        spend_gate(&d, None, budget(Pace::Spent, true), NOW),
        SpendGate::Go
    );
}

#[test]
fn spend_gate_defers_with_retry_time() {
    let d = capped(100_000, 3);
    assert_eq!(
        spend_gate(
            &d,
            paid(Some(1_000), PaceNeed::Urgent),
            budget(Pace::Low, true),
            NOW
        ),
        SpendGate::Defer {
            retry_at_ms: Some(NOW + HOUR_MS),
            why: "Waiting for the budget".into(),
        }
    );
    assert_eq!(
        spend_gate(
            &d,
            paid(Some(1_000), PaceNeed::Routine),
            budget(Pace::Full, false),
            NOW
        ),
        SpendGate::Go
    );
}

#[test]
fn spend_gate_refuses_over_cap() {
    let mut d = capped(10_000, 0);
    d.spent_micros = 9_000;
    let open = budget(Pace::Full, false);
    assert!(matches!(
        spend_gate(&d, paid(Some(2_000), PaceNeed::Urgent), open, NOW),
        SpendGate::Refuse { .. }
    ));
    assert_eq!(
        spend_gate(&d, paid(Some(1_000), PaceNeed::Urgent), open, NOW),
        SpendGate::Go
    );
    d.attempts = 3;
    assert_eq!(
        spend_gate(&d, paid(Some(1), PaceNeed::Urgent), open, NOW),
        SpendGate::Refuse {
            why: "Tried three times.".into()
        }
    );
}

#[test]
fn spend_gate_unpriced_paid_step_defers_when_spent() {
    let d = capped(10_000, 2);
    // An estimate of nothing is not "free": it waits like any paid step.
    let gate = spend_gate(
        &d,
        paid(None, PaceNeed::Urgent),
        budget(Pace::Full, true),
        NOW,
    );
    assert!(matches!(gate, SpendGate::Defer { .. }), "{gate:?}");
    let gate = spend_gate(
        &d,
        paid(Some(0), PaceNeed::Urgent),
        budget(Pace::Full, true),
        NOW,
    );
    assert!(matches!(gate, SpendGate::Defer { .. }), "{gate:?}");
}

#[test]
fn spend_gate_pace_by_need() {
    let d = capped(1_000_000, 10);
    let gate =
        |need, pace| spend_gate(&d, paid(Some(1), need), budget(pace, false), NOW) == SpendGate::Go;
    assert!(!gate(PaceNeed::Optional, Pace::Saving));
    assert!(gate(PaceNeed::Optional, Pace::Full));
    assert!(gate(PaceNeed::Routine, Pace::Saving));
    assert!(!gate(PaceNeed::Routine, Pace::Low));
    assert!(gate(PaceNeed::Urgent, Pace::Low));
    for need in [PaceNeed::Urgent, PaceNeed::Routine, PaceNeed::Optional] {
        assert!(!gate(need, Pace::Spent), "{need:?}");
    }
}

#[test]
fn spend_gate_run_cap_binds_without_price() {
    let mut d = capped(0, 2);
    let open = budget(Pace::Full, false);
    assert_eq!(
        spend_gate(&d, paid(None, PaceNeed::Routine), open, NOW),
        SpendGate::Go
    );
    d.runs = 2;
    assert!(matches!(
        spend_gate(&d, paid(None, PaceNeed::Routine), open, NOW),
        SpendGate::Refuse { .. }
    ));
    // A money cap alone cannot bound a step without a price.
    let money_only = capped(1_000_000, 0);
    assert!(matches!(
        spend_gate(&money_only, paid(None, PaceNeed::Routine), open, NOW),
        SpendGate::Refuse { .. }
    ));
}

#[test]
fn spend_gate_refuses_duty_without_caps() {
    let d = capped(0, 0);
    assert_eq!(
        spend_gate(
            &d,
            paid(Some(1), PaceNeed::Urgent),
            budget(Pace::Full, false),
            NOW
        ),
        SpendGate::Refuse {
            why: "This may not spend.".into()
        }
    );
}

#[test]
fn budget_frees_at_drops_oldest_spends() {
    let spends = [
        (NOW - 30 * HOUR_MS, 900), // yesterday: no longer counts
        (NOW - 20 * HOUR_MS, 400),
        (NOW - 10 * HOUR_MS, 300),
        (NOW - HOUR_MS, 400),
    ];
    // 1 100 spent today against 1 000: the 400 from 20 h ago must age out.
    assert_eq!(
        budget_frees_at(&spends, 1_000, NOW),
        Some(NOW - 20 * HOUR_MS + DAY_MS)
    );
    // Against 600 the 300 from 10 h ago must go too.
    assert_eq!(
        budget_frees_at(&spends, 600, NOW),
        Some(NOW - 10 * HOUR_MS + DAY_MS)
    );
    // Not spent, or no budget: nothing to wait for.
    assert_eq!(budget_frees_at(&spends, 2_000, NOW), None);
    assert_eq!(budget_frees_at(&spends, 0, NOW), None);
}

#[test]
fn backoff_doubles_up_to_six_hours() {
    assert_eq!(backoff_ms(1), 30 * MINUTE_MS);
    assert_eq!(backoff_ms(2), HOUR_MS);
    assert_eq!(backoff_ms(3), 2 * HOUR_MS);
    assert_eq!(backoff_ms(5), 6 * HOUR_MS);
    assert_eq!(backoff_ms(40), 6 * HOUR_MS);
    assert_eq!(backoff_ms(0), 30 * MINUTE_MS);
}

#[test]
fn due_between_takes_due_and_retry_inside_window() {
    let (from, to) = (NOW - 10 * HOUR_MS, NOW);
    let mut due_inside = duty("a", DutyKind::Fix, DutyState::Open);
    due_inside.due_ms = Some(NOW - 2 * HOUR_MS);
    let mut retry_inside = duty("b", DutyKind::Verify, DutyState::Waiting);
    retry_inside.retry_at_ms = Some(NOW - 8 * HOUR_MS);
    let mut settled = duty("c", DutyKind::Fix, DutyState::Done);
    settled.due_ms = Some(NOW - 3 * HOUR_MS);
    let mut later = duty("d", DutyKind::Fix, DutyState::Open);
    later.due_ms = Some(NOW + HOUR_MS);
    let mut before = duty("e", DutyKind::Fix, DutyState::Blocked);
    before.retry_at_ms = Some(from - 1);
    let undated = duty("f", DutyKind::Fix, DutyState::Open);
    let duties = [due_inside, retry_inside, settled, later, before, undated];
    let ids: Vec<&str> = due_between(&duties, from, to)
        .iter()
        .map(|d| d.id.as_str())
        .collect();
    assert_eq!(ids, vec!["b", "a"]);
}

#[test]
fn owed_lines_put_the_developer_first() {
    let mut mine = duty("m", DutyKind::Verify, DutyState::Blocked);
    mine.next_actor = Actor::Developer;
    mine.result = Some("No CI workflow is known to run e2e.".into());
    mine.created_at_ms = NOW - 2 * DAY_MS;
    let mut ci = duty("c", DutyKind::Verify, DutyState::Waiting);
    ci.next_actor = Actor::Outside;
    ci.due_ms = Some(NOW + 3 * HOUR_MS);
    let done = duty("x", DutyKind::Fix, DutyState::Done);
    let lines = owed_lines(&[ci, done, mine], NOW);
    assert_eq!(
        lines,
        vec![
            "- you: Duty m — No CI workflow is known to run e2e. (since 2d)".to_string(),
            "- others: Duty c · due in 3h (since 1h)".to_string(),
        ]
    );
}

#[test]
fn evidence_keeps_the_first_and_the_newest() {
    let mut d = duty("d", DutyKind::Fix, DutyState::Open);
    d.evidence = (0..20)
        .map(|i| Evidence {
            at_ms: i,
            ..Evidence::default()
        })
        .collect();
    d.trim_evidence();
    let kept: Vec<u64> = d.evidence.iter().map(|e| e.at_ms).collect();
    assert_eq!(kept.len(), MAX_EVIDENCE);
    assert_eq!(kept[0], 0);
    assert_eq!(kept[1], 9);
    assert_eq!(*kept.last().unwrap(), 19);
}

#[test]
fn duty_ids_are_short_and_differ_by_time() {
    let a = duty_id(DutyKind::Condition, "ci:build", NOW);
    assert_eq!(a.len(), 11);
    assert!(a.starts_with('d'));
    assert_eq!(a, duty_id(DutyKind::Condition, "ci:build", NOW));
    assert_ne!(a, duty_id(DutyKind::Condition, "ci:build", NOW + 1));
}
