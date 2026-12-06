//! What doppel follows, in the briefing (plan 40, P4.6), and release test
//! 4: five projects in one afternoon.

use super::*;
use raum_core::doppel::Origin;
use raum_core::doppel::duty::{Anchor, NewDuty, Opened, Tell, tell};

use crate::commands::doppel::DoppelService;

const HOUR: u64 = 60 * 60 * 1000;
const NOW: u64 = 1_796_000_000_000;

fn duty(id: &str, kind: DutyKind, state: DutyState, actor: Actor) -> Duty {
    Duty {
        id: id.into(),
        kind,
        subject: format!("{}:{id}", kind.as_str()),
        state,
        next_actor: actor,
        title: format!("Duty {id}"),
        created_at_ms: NOW - 50 * HOUR,
        updated_at_ms: NOW - 50 * HOUR,
        actor_since_ms: NOW - 50 * HOUR,
        origin: Origin::ObservedByCode,
        ..Duty::default()
    }
}

fn ids(b: &DoppelBriefing) -> Vec<String> {
    b.duties.iter().map(|d| d.id.clone()).collect()
}

#[test]
fn briefing_lists_settled_blocked_and_standing_duties() {
    let (since, until) = (NOW - 10 * HOUR, NOW);
    let mut green = duty("green", DutyKind::Verify, DutyState::Done, Actor::Doppel);
    green.closed_at_ms = Some(NOW - 2 * HOUR);
    green.result = Some("CI ran cargo test on abc1234: ci passed.".into());
    let mut dropped = duty(
        "dropped",
        DutyKind::Verify,
        DutyState::Dropped,
        Actor::Doppel,
    );
    dropped.closed_at_ms = Some(NOW - 2 * HOUR);
    let mut long_ago = duty("long_ago", DutyKind::Verify, DutyState::Done, Actor::Doppel);
    long_ago.closed_at_ms = Some(since - HOUR);
    let mut blocked = duty(
        "blocked",
        DutyKind::Fix,
        DutyState::Blocked,
        Actor::Developer,
    );
    blocked.actor_since_ms = NOW - 3 * HOUR;
    blocked.result = Some("#12 merged, but CI on main failed: ci.".into());
    // Failing for days, still reported: listed although it began before.
    let failing = duty(
        "failing",
        DutyKind::Condition,
        DutyState::Open,
        Actor::Developer,
    );
    let mut cleared = duty(
        "cleared",
        DutyKind::Condition,
        DutyState::Done,
        Actor::Developer,
    );
    cleared.closed_at_ms = Some(NOW - HOUR);
    cleared.result = Some("No longer reported.".into());
    let following = duty(
        "following",
        DutyKind::Verify,
        DutyState::Open,
        Actor::Doppel,
    );

    let b = briefing(
        &[(
            "p".to_string(),
            Ledger::default(),
            vec![
                green, dropped, long_ago, blocked, failing, cleared, following,
            ],
        )],
        &[],
        since,
        until,
    );
    assert_eq!(
        ids(&b),
        ["blocked", "failing", "cleared", "green"],
        "waiting on you, then what still fails, then what was settled"
    );
    let line = |id: &str| b.duties.iter().find(|d| d.id == id).unwrap();
    assert!(line("failing").standing);
    assert!(!line("cleared").standing, "settled: no longer standing");
    assert_eq!(line("failing").since_ms, NOW - 50 * HOUR);
    assert_eq!(
        line("green").result.as_deref(),
        Some("CI ran cargo test on abc1234: ci passed.")
    );
    let json = serde_json::to_value(&b).unwrap();
    assert_eq!(
        json["duties"][0],
        serde_json::json!({
            "projectSlug": "p",
            "id": "blocked",
            "kind": "fix",
            "state": "blocked",
            "title": "Duty blocked",
            "result": "#12 merged, but CI on main failed: ci.",
            "sinceMs": NOW - 50 * HOUR,
            "standing": false,
        })
    );
}

#[test]
fn briefing_lists_developer_owned_since_window() {
    let (since, until) = (NOW - 10 * HOUR, NOW);
    let mut new_question = duty(
        "new",
        DutyKind::Decision,
        DutyState::Waiting,
        Actor::Developer,
    );
    new_question.actor_since_ms = NOW - HOUR;
    // Waiting on the developer since before they left: they knew.
    let mut old_question = duty(
        "old",
        DutyKind::Decision,
        DutyState::Waiting,
        Actor::Developer,
    );
    old_question.actor_since_ms = since - HOUR;
    // An agent is on it: nothing for them.
    let mut agent = duty("agent", DutyKind::Fix, DutyState::Open, Actor::Agent);
    agent.actor_since_ms = NOW - HOUR;
    let b = briefing(
        &[(
            "p".to_string(),
            Ledger::default(),
            vec![new_question, old_question, agent],
        )],
        &[],
        since,
        until,
    );
    assert_eq!(ids(&b), ["new"]);
}

#[test]
fn briefing_shows_covered_standing_once() {
    let (since, until) = (NOW - 10 * HOUR, NOW);
    let a = duty(
        "ci_a",
        DutyKind::Condition,
        DutyState::Open,
        Actor::Developer,
    );
    let b_fail = duty(
        "ci_b",
        DutyKind::Condition,
        DutyState::Open,
        Actor::Developer,
    );
    // A live duty that stands in for both failures (the work plan's
    // maintain kind), itself waiting on the developer since the window.
    let mut cover = duty("cover", DutyKind::Fix, DutyState::Blocked, Actor::Developer);
    cover.actor_since_ms = NOW - HOUR;
    cover.anchor = Anchor {
        keys: vec![a.subject.clone(), b_fail.subject.clone()],
        ..Anchor::default()
    };
    let duties = vec![a, b_fail, cover];
    let covers: BTreeMap<String, String> = [
        ("ci_a".to_string(), "cover".to_string()),
        ("ci_b".to_string(), "cover".to_string()),
    ]
    .into_iter()
    .collect();
    let mut out = DoppelBriefing::empty(since, until);
    out.absorb_duties_with("p", &duties, &covers);
    assert_eq!(ids(&out), ["cover"], "listed once, as its cover");
    assert!(
        out.duties[0].standing,
        "a covered failure still counts as not all clear"
    );
}

/// Release test 4: five projects, staggered results in one afternoon while
/// the developer works in the fifth. Two checks settle green, one is
/// blocked, one failure stands, one blocked duty is due in two hours.
/// Exactly one tell interrupts (the due one), and the one briefing puts
/// each duty under its own project.
#[test]
fn five_projects_one_afternoon() {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    let store = svc.store();
    let start = NOW - 5 * HOUR;
    let open = |slug: &str, new: NewDuty, at: u64| match store.open_duty(slug, new, at).unwrap() {
        Opened::New(d) => d,
        other => panic!("not opened: {other:?}"),
    };
    let check = |subject: &str| NewDuty {
        kind: DutyKind::Verify,
        subject: subject.into(),
        title: format!("{subject} not confirmed on main"),
        next_actor: Actor::Doppel,
        step: "ci".into(),
        origin: Origin::ModelFromProject,
        ..NewDuty::default()
    };
    let mut tells: Vec<Tell> = Vec::new();
    let mut step = |slug: &str, before: &Duty, at: u64, f: &dyn Fn(&mut Duty)| {
        let after = store
            .update_duty(slug, &before.id, at, |d| {
                f(d);
                true
            })
            .unwrap()
            .unwrap();
        tells.extend(tell(Some(before), &after, at));
    };

    // one, two: a skipped check settles green on its workflow.
    for (slug, at) in [("one", start + HOUR), ("two", start + 2 * HOUR)] {
        let d = open(slug, check("verify:/w@a#cargo test"), start);
        step(slug, &d, at, &|d| {
            d.state = DutyState::Done;
            d.result = Some("CI ran cargo test on abc1234: ci passed.".into());
        });
    }
    // three: no workflow runs the check.
    let d = open("three", check("verify:/w@a#e2e"), start);
    step("three", &d, start + 3 * HOUR, &|d| {
        d.state = DutyState::Blocked;
        d.next_actor = Actor::Developer;
        d.result = Some("No CI workflow is known to run e2e.".into());
    });
    // four: a red default branch that stays red.
    open(
        "four",
        NewDuty {
            kind: DutyKind::Condition,
            subject: "ci:build".into(),
            title: "Workflow `build` is failing on `main`".into(),
            next_actor: Actor::Developer,
            step: "failing".into(),
            origin: Origin::ObservedByCode,
            created_at_ms: Some(start - 24 * HOUR),
            observed_at_ms: start + 4 * HOUR,
            ..NewDuty::default()
        },
        start + HOUR,
    );
    // five, the active project: a fix blocked on the developer, due soon.
    let d = open(
        "five",
        NewDuty {
            kind: DutyKind::Fix,
            subject: "fix:ab12cd@1".into(),
            title: "Fix: login fails for new users".into(),
            next_actor: Actor::Agent,
            step: "main_ci".into(),
            origin: Origin::DeveloperClick,
            due_ms: Some(NOW + 2 * HOUR),
            ..NewDuty::default()
        },
        start,
    );
    step("five", &d, NOW, &|d| {
        d.state = DutyState::Blocked;
        d.next_actor = Actor::Developer;
        d.result = Some("#12 merged, but CI on main failed: ci.".into());
    });

    assert_eq!(
        tells.len(),
        2,
        "the blocked check and the due fix: {tells:?}"
    );
    let urgent: Vec<&Tell> = tells.iter().filter(|t| t.urgent).collect();
    assert_eq!(urgent.len(), 1, "exactly one interrupts");
    assert_eq!(
        urgent[0].text,
        "Fix: login fails for new users. #12 merged, but CI on main failed: ci."
    );

    let slugs = ["one", "two", "three", "four", "five"];
    let projects: Vec<(String, Ledger, Vec<Duty>)> = slugs
        .iter()
        .map(|slug| {
            (
                (*slug).to_string(),
                Ledger::default(),
                briefing_duties(store, slug, start),
            )
        })
        .collect();
    let b = briefing(&projects, &[], start, NOW);
    assert_eq!(b.duties.len(), 5, "{:?}", b.duties);
    for slug in slugs {
        let lines: Vec<&BriefDuty> = b.duties.iter().filter(|d| d.project_slug == slug).collect();
        assert_eq!(lines.len(), 1, "{slug}: one line under its project");
        let line = lines[0];
        let stored = store.duties(slug, DutyFilter::All);
        assert_eq!(line.id, stored[0].id, "{slug}: its own duty");
        match slug {
            "one" | "two" => assert_eq!(line.state, DutyState::Done),
            "three" | "five" => assert_eq!(line.state, DutyState::Blocked),
            _ => {
                assert!(line.standing);
                assert_eq!(line.since_ms, start - 24 * HOUR);
            }
        }
    }
    // Grouped by project in one briefing.
    let order: Vec<&str> = b.duties.iter().map(|d| d.project_slug.as_str()).collect();
    let mut sorted = order.clone();
    sorted.sort_unstable();
    assert_eq!(order, sorted);
}
