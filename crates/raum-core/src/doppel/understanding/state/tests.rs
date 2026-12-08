use super::*;
use crate::doppel::WATCH_ISSUES;
use crate::doppel::knowledge::Probe;
use crate::doppel::situation::{Commitment, CommitmentKind};
use crate::doppel::understanding::Cite;
use crate::doppel::understanding::testkit::{
    DAY, NOW, file, none, now_texts, part, shop, sights, sources,
};

fn sight<'a>(all: &'a [StageSight], stage: LifeStage, what: &str) -> &'a Sight {
    all.iter()
        .find(|s| s.stage == stage)
        .and_then(|s| s.sights.iter().find(|x| x.what == what))
        .unwrap_or_else(|| panic!("no sight {what:?} in {stage:?}: {all:#?}"))
}

fn why(s: &Sight) -> &str {
    s.status
        .why()
        .unwrap_or_else(|| panic!("{s:?} is not NotPossible"))
}

#[test]
fn sights_follow_watch_status_and_blind_reasons() {
    let mut l = shop();
    l.blind
        .insert(WATCH_CI.into(), "not logged in to gh".into());
    l.situation
        .inventory
        .blind
        .insert("releases".into(), "gh could not list releases".into());
    let mut views = sources();
    for v in &mut views {
        match v.id.as_str() {
            WATCH_ISSUES => v.status = SourceStatus::Muted,
            WATCH_AUDIT => v.status = SourceStatus::Denied,
            WATCH_DEPENDENCIES => v.status = SourceStatus::NeedsConsent,
            _ => {}
        }
    }
    let all = sights(&l, &views, false);

    use LifeStage as S;
    assert_eq!(
        sight(&all, S::Workflow, "pull requests waiting on you").status,
        SightStatus::Allowed
    );
    assert_eq!(
        why(sight(&all, S::Workflow, "CI on the default branch")),
        "not logged in to gh"
    );
    assert_eq!(
        why(sight(&all, S::Product, "new issues")),
        "you switched it off"
    );
    assert_eq!(
        why(sight(&all, S::Dependencies, "dependency audits")),
        "you said no"
    );
    assert_eq!(
        sight(&all, S::Dependencies, "dependency research").status,
        SightStatus::Waiting
    );
    assert_eq!(
        why(sight(&all, S::Release, "releases")),
        "gh could not list releases"
    );
    // The model has CI: building is seen through it, never by doppel.
    assert_eq!(
        why(sight(
            &all,
            S::Build,
            "whether it builds and its tests pass"
        )),
        "doppel never builds or runs tests; CI shows it"
    );
    assert!(
        all.iter()
            .find(|s| s.stage == S::Stack)
            .unwrap()
            .sights
            .is_empty()
    );

    // Without a CI entry nobody knows how it could be.
    let bare = Ledger::default();
    let all = sights(&bare, &sources(), false);
    assert_eq!(
        sight(&all, S::Build, "whether it builds and its tests pass").status,
        SightStatus::Unknown
    );
}

#[test]
fn a_part_is_seen_through_its_status_check_or_says_why_not() {
    use LifeStage as S;
    let fly = "Fly.io app `shop-web`";
    // Buildable from a verified part: the next question asks for it.
    let l = shop();
    assert_eq!(
        sight(&sights(&l, &sources(), false), S::Deploy, fly).status,
        SightStatus::Waiting
    );
    // Checks off for the project.
    assert_eq!(
        why(sight(&sights(&l, &sources(), true), S::Deploy, fly)),
        "checks are switched off for this project"
    );
    // Allowed.
    let mut allowed = shop();
    let id = allowed.understanding.parts()[0].id.to_string();
    allowed.knowledge.probes.push(Probe {
        id: "p1".into(),
        command: "fly status -a shop-web".into(),
        status: ProbeStatus::Allowed,
        part: Some(id.clone()),
        ..Probe::default()
    });
    assert_eq!(
        sight(&sights(&allowed, &sources(), false), S::Deploy, fly).status,
        SightStatus::Allowed
    );
    // Denied.
    allowed.knowledge.probes[0].status = ProbeStatus::Denied;
    assert_eq!(
        why(sight(&sights(&allowed, &sources(), false), S::Deploy, fly)),
        "you said no"
    );

    // No template for the provider.
    let mut l = Ledger::default();
    part(
        &mut l,
        "deploy.targets",
        "render",
        "shop",
        &[],
        file("render.yaml", 1, "name: shop"),
    );
    assert_eq!(
        why(sight(
            &sights(&l, &sources(), false),
            S::Deploy,
            "Render service `shop`"
        )),
        "I do not know how to check Render service `shop` yet"
    );
    // A scope key the files do not give and nothing looks up.
    let mut l = Ledger::default();
    part(
        &mut l,
        "deploy.targets",
        "kubernetes",
        "web",
        &[],
        file("k8s/web.yaml", 3, "name: web"),
    );
    assert_eq!(
        why(sight(
            &sights(&l, &sources(), false),
            S::Deploy,
            "Kubernetes workload `web`"
        )),
        "I need its namespace, and the files do not say it"
    );
    // Only named in a chat.
    let mut l = Ledger::default();
    part(
        &mut l,
        "deploy.targets",
        "fly",
        "shop-web",
        &[],
        Cite::Chat {
            harness: "Codex".into(),
            at_ms: NOW - DAY,
        },
    );
    assert_eq!(
        why(sight(&sights(&l, &sources(), false), S::Deploy, fly)),
        "it is only named in a chat"
    );
}

#[test]
fn observe_parts_without_a_reader_are_not_watched_with_a_reason() {
    use LifeStage as S;
    let mut l = shop();
    part(
        &mut l,
        "observe.monitoring",
        "sentry",
        "shop-web",
        &[],
        file("sentry.client.config.ts", 2, "Sentry.init"),
    );
    let all = sights(&l, &sources(), false);
    let s = sight(&all, S::Observe, "Sentry `shop-web`");
    assert_eq!(why(s), "reading errors from Sentry is not supported yet");
    assert_eq!(s.part.as_deref(), Some(l.understanding.parts()[1].id));
    // A deploy part has no log sight before plan 60: its status check only.
    let deploy = &all.iter().find(|s| s.stage == S::Deploy).unwrap().sights;
    assert_eq!(deploy.len(), 2, "{deploy:?}");
    assert_eq!(
        not_watched_lines(&all),
        vec!["Sentry `shop-web` (reading errors from Sentry is not supported yet)"]
    );

    // Nothing named for how it is watched: nobody knows.
    let all = sights(&shop(), &sources(), false);
    let s = sight(&all, S::Observe, "how it is monitored");
    assert_eq!(s.status, SightStatus::Unknown);
    assert_eq!(
        not_watched_lines(&all),
        vec!["how it is monitored"],
        "a part the next question asks for is not listed"
    );

    // The files say there is none: nothing to see, nothing unknown.
    let mut l = shop();
    none(
        &mut l,
        "observe.monitoring",
        "nothing is monitored",
        file("README.md", 20, "no monitoring"),
    );
    let all = sights(&l, &sources(), false);
    assert!(
        all.iter()
            .find(|s| s.stage == S::Observe)
            .unwrap()
            .sights
            .is_empty()
    );

    // An operate reader (plan 60) adds its sight for a target.
    let reader = |p: &PartRef<'_>| -> Option<OperateSight> {
        (p.provider == "fly").then(|| OperateSight {
            what: "errors from Fly.io app `shop-web`".into(),
            status: SightStatus::Allowed,
        })
    };
    let l = shop();
    let views = sources();
    let all = stage_sights(&SightInput {
        ledger: &l,
        sources: &views,
        observe_off: false,
        operate: &reader,
        now_ms: NOW,
        offset_min: 0,
    });
    assert_eq!(
        sight(&all, S::Deploy, "errors from Fly.io app `shop-web`").status,
        SightStatus::Allowed
    );
}

fn fact(summary: &str, since_ms: u64) -> FactState {
    FactState {
        digest: "d".into(),
        first_seen_ms: since_ms,
        since_ms,
        summary: summary.into(),
    }
}

#[test]
fn now_lines_put_failures_first_and_stay_short() {
    use LifeStage as S;
    let mut l = shop();
    // Workflow: a failing workflow, reviews waiting; CI answered today.
    l.checked_at_ms.insert(WATCH_CI.into(), NOW - 60_000);
    l.facts.insert(
        "pull_requests:review:12".into(),
        fact("PR #12 waits for your review", NOW - DAY),
    );
    l.facts.insert(
        "pull_requests:review:14".into(),
        fact("PR #14 waits for your review", NOW - DAY),
    );
    let all = sights(&l, &sources(), false);
    assert_eq!(
        now_texts(&all, S::Workflow),
        vec![
            "CI on the default branch passes",
            "2 pull requests wait for your review"
        ]
    );
    let long = "a".repeat(200);
    l.facts
        .insert(format!("ci:{long}"), fact("CI failed", NOW - 2 * DAY));
    let all = sights(&l, &sources(), false);
    let workflow = all.iter().find(|s| s.stage == S::Workflow).unwrap();
    assert!(workflow.now[0].failure);
    assert!(workflow.now[0].text.starts_with("CI `aaa"));
    assert!(workflow.now[0].text.chars().count() <= NOW_CHARS);
    assert_eq!(workflow.now[1].text, "2 pull requests wait for your review");
    assert_eq!(workflow.now.len(), 2, "no passing line while one fails");

    // Deploy: four things true, failures first, three kept.
    let mut l = shop();
    for env in ["production", "staging"] {
        l.situation.commitments.push(Commitment {
            id: format!("service:{env}"),
            kind: CommitmentKind::Service,
            subject: env.into(),
            at_ms: NOW - 3 * DAY,
            ..Commitment::default()
        });
    }
    l.facts.insert(
        "deployments:staging".into(),
        fact("The latest deployment to staging failed", NOW - DAY),
    );
    l.knowledge.probes.push(Probe {
        id: "p1".into(),
        command: "fly status -a shop-web".into(),
        status: ProbeStatus::Allowed,
        last_run_ms: NOW - 60_000,
        last_exit: Some(1),
        ..Probe::default()
    });
    let all = sights(&l, &sources(), false);
    assert_eq!(
        now_texts(&all, S::Deploy),
        vec![
            "the latest deployment to `staging` failed on 3 Dec",
            "`fly status -a shop-web` reported a problem on 4 Dec",
            "last deployed to `production` on 1 Dec",
        ]
    );

    // Dependencies, security and product from the watches' summaries.
    let mut l = shop();
    l.facts.insert(
        "dependabot_prs:open".into(),
        fact("3 open Dependabot pull requests", NOW),
    );
    l.facts.insert(
        "audit:npm".into(),
        fact("npm audit reports 2 problems", NOW - 2 * DAY),
    );
    l.facts
        .insert("security_alerts:7".into(), fact("Alert 7: lodash", NOW));
    l.facts.insert(
        "security_alerts:lower".into(),
        fact("4 further open dependency alerts of lower severity", NOW),
    );
    l.facts.insert(
        "issues:open".into(),
        fact("50 or more open issues; newest #120", NOW),
    );
    let all = sights(&l, &sources(), false);
    assert_eq!(
        now_texts(&all, S::Dependencies),
        vec![
            "an audit reports a problem since 2 Dec",
            "3 dependency updates wait"
        ]
    );
    assert_eq!(
        now_texts(&all, S::Security),
        vec!["5 security alerts are open"]
    );
    assert_eq!(
        now_texts(&all, S::Product),
        vec!["50 or more issues are open"]
    );
    for stage in &all {
        assert!(stage.now.len() <= NOW_PER_STAGE);
    }
}
