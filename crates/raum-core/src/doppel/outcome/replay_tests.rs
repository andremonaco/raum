//! Task 5.6: "Get raum 0.3.0 ready for release by Friday", replayed from
//! Thursday to Friday on a fake clock, with an agent at work, two restarts
//! and the release branch force-pushed under a verified result.

use std::slice;

use super::testkit::*;
use super::*;

/// The commit the owner's second fix makes the release branch.
const FINAL_HEAD: &str = "e5f60718293a4b5c6d7e8f9012345678901234ab";

/// What the app does around the pure functions: reconcile on a beat,
/// let the picker take a due step through its gate, start it, restart.
struct Replay {
    o: Outcome,
    said: Vec<String>,
    urgent: Vec<String>,
    started: Vec<String>,
}

impl Replay {
    fn accept(text: &str) -> Self {
        let DelegationRead::Accept(terms) = read_delegation(&DelegationInput {
            text,
            author: MessageAuthor::Typed,
            project: Some(&raum()),
            projects: &[raum()],
            now_ms: NOW,
            utc_offset_minutes: OFFSET,
        }) else {
            panic!("the owner's order is accepted");
        };
        let workflow = include_str!("../../../../../.github/workflows/propose-release.yml");
        let process = detect_process(
            &[(
                ".github/workflows/propose-release.yml".into(),
                workflow.into(),
            )],
            "main",
        );
        let new = NewOutcome {
            terms,
            process,
            source: OutcomeSource {
                message_seq: Some(7),
                origin: Origin::DeveloperTyped,
                author: MessageAuthor::Typed,
                said: text.into(),
                at_ms: NOW,
            },
        };
        let o = new.into_outcome(ID.into(), NOW);
        let receipt = receipt(&o, NOW);
        Self {
            o,
            said: vec![receipt],
            urgent: Vec::new(),
            started: Vec::new(),
        }
    }

    fn read(&mut self, obs: &Observation) {
        let r = reconcile(&self.o, obs, auto());
        for t in r.tells {
            if t.urgent {
                self.urgent.push(t.text.clone());
            }
            self.said.push(t.text);
        }
        self.o = r.outcome;
    }

    /// The picker's turn: the outcome's step, if due, through its gate.
    fn pick(&mut self, at: u64, agent_working: bool) -> Option<PrepareGate> {
        if step_candidates(slice::from_ref(&self.o), at, OFFSET).is_empty() {
            return None;
        }
        let ctx = PrepareContext {
            agent_working,
            prepares_today: prepares_since(slice::from_ref(&self.o), at),
            ..open_gate(at)
        };
        let gate = prepare_gate(&self.o, &ctx);
        if let PrepareGate::Go(t) = &gate {
            let branch = correction_branch(&self.o, t);
            assert!(begin_prepare(&mut self.o, t, branch.clone(), at));
            assert!(correction_brief(&self.o, t).is_some());
            assert!(prepared_started(
                &mut self.o,
                &t.key,
                format!("/worktrees/{branch}"),
                format!("raum-doppel-{}", self.started.len() + 1),
                AgentKind::Codex,
                at,
            ));
            self.started.push(branch);
        } else if let Some(t) = apply_gate(&mut self.o, &gate, at) {
            self.said.push(t.text);
        }
        Some(gate)
    }

    /// raum quits and starts again: the record is all that is left.
    fn restart(&mut self) {
        let stored = serde_json::to_string(&self.o).unwrap();
        self.o = serde_json::from_str(&stored).unwrap();
    }
}

fn at(o: &Outcome, when: u64, head: &str, version: &str, ci: Read<CiRead>) -> Observation {
    observe(o, when, &pr(41, head, "0.2.2"), files(head, version), ci)
}

fn with_agent(mut obs: Observation) -> Observation {
    obs.agent_working = true;
    obs
}

fn with_prepared(mut obs: Observation) -> Observation {
    obs.prepared = Some(Read::Seen(right_correction()));
    obs
}

#[test]
fn thursday_to_friday() {
    let mut day = Replay::accept(SAID);
    assert!(day.said[0].starts_with("I'll get raum 0.3.0 ready for release by Fri 18 Dec"));

    // Thursday 11:00 in Berlin: the bot proposes 0.2.2 while an agent works.
    let t0 = NOW;
    day.read(&with_agent(at(
        &day.o,
        t0,
        BOT_HEAD,
        "0.2.2",
        ci_running(BOT_HEAD),
    )));
    assert_eq!(day.o.next.step, StepKind::Prepare);
    assert!(matches!(
        day.pick(t0, true),
        Some(PrepareGate::Defer { .. })
    ));
    assert_eq!(day.pick(t0 + 10 * MIN, true), None, "not before it is due");
    day.read(&with_agent(at(
        &day.o,
        t0 + 30 * MIN,
        BOT_HEAD,
        "0.2.2",
        ci_running(BOT_HEAD),
    )));
    assert!(matches!(
        day.pick(t0 + 30 * MIN, true),
        Some(PrepareGate::Defer { .. })
    ));
    assert!(
        day.started.is_empty(),
        "nothing starts while the agent works"
    );

    // The agent is done: the correction is prepared in isolation.
    day.read(&at(
        &day.o,
        t0 + HOUR,
        BOT_HEAD,
        "0.2.2",
        ci_green(BOT_HEAD),
    ));
    assert!(matches!(
        day.pick(t0 + HOUR, false),
        Some(PrepareGate::Go(_))
    ));
    assert_eq!(
        day.started,
        vec!["doppel/release-0.3.0-a1b2c3d-o0123456789".to_string()]
    );

    // raum restarts while it runs: nothing starts twice.
    day.restart();
    assert_eq!(day.pick(t0 + HOUR + 5 * MIN, false), None);
    assert_eq!(
        prepare_gate(&day.o, &open_gate(t0 + HOUR + 5 * MIN)),
        PrepareGate::No("there is nothing to prepare")
    );

    // The session committed; code finds it right. The bot's branch is as it was.
    day.read(&with_prepared(at(
        &day.o,
        t0 + 90 * MIN,
        BOT_HEAD,
        "0.2.2",
        ci_green(BOT_HEAD),
    )));
    assert_eq!(
        day.o.prepared.as_ref().map(|p| p.state),
        Some(PreparedState::Ready)
    );
    assert_eq!(
        day.o.candidate.as_ref().map(|c| c.head_sha.as_str()),
        Some(BOT_HEAD)
    );
    assert!(day.said.last().unwrap().contains("Nothing was pushed"));

    // The owner applies it: the release branch moves; CI runs, then passes.
    day.read(&at(
        &day.o,
        t0 + 3 * HOUR,
        FIXED_HEAD,
        "0.3.0",
        ci_running(FIXED_HEAD),
    ));
    assert_eq!(
        day.o.verified, None,
        "not before its checks passed at that commit"
    );
    assert_eq!(day.o.next.step, StepKind::WaitCi);
    day.read(&at(
        &day.o,
        t0 + 3 * HOUR + 30 * MIN,
        FIXED_HEAD,
        "0.3.0",
        ci_green(FIXED_HEAD),
    ));
    assert_eq!(day.o.state, OutcomeState::Verified);
    assert!(
        day.said
            .last()
            .unwrap()
            .starts_with("Ready: raum 0.3.0 holds every check at b2c3d4e")
    );

    // Thursday evening: a push to main makes the bot force-push 0.2.2 again.
    let evening = THU_MIDNIGHT + 18 * HOUR;
    day.read(&at(
        &day.o,
        evening,
        REPUSHED_HEAD,
        "0.2.2",
        ci_running(REPUSHED_HEAD),
    ));
    assert_eq!(day.o.verified, None);
    assert_ne!(day.o.state, OutcomeState::Verified);
    assert!(
        day.said
            .last()
            .unwrap()
            .starts_with("No longer ready: #41 changed from b2c3d4e to c3d4e5f.")
    );
    assert!(matches!(day.pick(evening, false), Some(PrepareGate::Go(_))));
    day.restart();
    day.read(&with_prepared(at(
        &day.o,
        evening + HOUR,
        REPUSHED_HEAD,
        "0.2.2",
        ci_running(REPUSHED_HEAD),
    )));
    assert_eq!(
        day.o.prepared.as_ref().map(|p| p.state),
        Some(PreparedState::Ready)
    );

    // Friday morning: the owner applies it again; a flaky test fails while
    // an agent looks at it, then passes at the same commit.
    let friday = THU_MIDNIGHT + 32 * HOUR;
    let before = day.said.len();
    day.read(&with_agent(at(
        &day.o,
        friday,
        FINAL_HEAD,
        "0.3.0",
        ci_red(FINAL_HEAD),
    )));
    assert_eq!(day.o.next.step, StepKind::WaitAgent);
    assert_eq!(
        day.said.len(),
        before,
        "no question while an agent is on it"
    );
    day.read(&at(
        &day.o,
        friday + 30 * MIN,
        FINAL_HEAD,
        "0.3.0",
        ci_green(FINAL_HEAD),
    ));
    let v = day.o.verified.clone().unwrap();
    assert_eq!((v.head.as_str(), v.at_ms), (FINAL_HEAD, friday + 30 * MIN));

    // The owner merges it. doppel merged nothing: it reads that it happened.
    let mut merged = pr(41, FINAL_HEAD, "0.2.2");
    merged.state = PrState::Merged;
    let obs = observe(
        &day.o,
        friday + HOUR,
        &merged,
        files(FINAL_HEAD, "0.3.0"),
        ci_green(FINAL_HEAD),
    );
    day.read(&obs);
    assert_eq!(day.o.state, OutcomeState::Done);
    let closure = day.o.closure.clone().unwrap();
    assert_eq!(
        (closure.by, closure.verified, closure.head.as_deref()),
        (Actor::Outside, true, Some(FINAL_HEAD))
    );

    // Two preparations, one per commit that needed one, never on the release branch.
    assert_eq!(
        day.started,
        vec![
            "doppel/release-0.3.0-a1b2c3d-o0123456789".to_string(),
            "doppel/release-0.3.0-c3d4e5f-o0123456789".into(),
        ]
    );
    assert_eq!(day.o.retired.len(), 2);
    assert!(
        day.o
            .retired
            .iter()
            .all(|p| p.state == PreparedState::Obsolete)
    );
    assert!(
        day.o
            .preparations()
            .all(|p| p.branch.starts_with("doppel/"))
    );
    // Each line once; the date was never at risk.
    assert_eq!(day.said.len(), 7, "{:#?}", day.said);
    let mut unique = day.said.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), day.said.len());
    assert!(day.urgent.is_empty(), "{:?}", day.urgent);
    assert!(
        day.said
            .iter()
            .filter(|s| s.contains("merg") || s.contains("Merg"))
            .all(|s| s.contains("Merging it is yours")
                || s.contains("was merged")
                || s.contains(STOP_LINE)),
        "{:#?}",
        day.said
    );
    assert_eq!(Control::from_action("merge"), None);

    // Ended: nothing more happens.
    assert!(step_candidates(slice::from_ref(&day.o), friday + 2 * HOUR, OFFSET).is_empty());
    let after = observe(
        &day.o,
        friday + 2 * HOUR,
        &merged,
        files(FINAL_HEAD, "0.3.0"),
        ci_green(FINAL_HEAD),
    );
    assert!(!reconcile(&day.o, &after, auto()).changed);
    assert_eq!(
        control(&day.o, &Control::Close, friday, OFFSET),
        Err("it has ended")
    );
}

#[test]
fn a_merge_after_drift_ends_unverified() {
    let mut day = Replay::accept(SAID);
    day.read(&at(&day.o, NOW, FIXED_HEAD, "0.3.0", ci_green(FIXED_HEAD)));
    assert_eq!(day.o.state, OutcomeState::Verified);

    day.read(&at(
        &day.o,
        NOW + HOUR,
        REPUSHED_HEAD,
        "0.2.2",
        ci_running(REPUSHED_HEAD),
    ));
    assert_eq!(day.o.verified, None);

    let mut merged = pr(41, REPUSHED_HEAD, "0.2.2");
    merged.state = PrState::Merged;
    let obs = observe(
        &day.o,
        NOW + 2 * HOUR,
        &merged,
        files(REPUSHED_HEAD, "0.2.2"),
        ci_green(REPUSHED_HEAD),
    );
    day.read(&obs);
    assert_eq!(day.o.state, OutcomeState::Done);
    assert_eq!(day.o.closure.as_ref().map(|c| c.verified), Some(false));
    assert!(
        day.said
            .last()
            .unwrap()
            .contains("so I end raum 0.3.0 ready for release as not verified"),
        "{:?}",
        day.said
    );
}
