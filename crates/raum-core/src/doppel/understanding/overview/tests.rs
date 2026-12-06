use super::*;
use crate::agent::AgentKind;
use crate::doppel::model::FactState;
use crate::doppel::situation::{Commitment, CommitmentKind, RELEASE_ID, Support};
use crate::doppel::sources::SourceStatus;
use crate::doppel::understanding::testkit::{DAY, NOW, file, note, part, shop, sources};
use crate::doppel::{WATCH_AUDIT, WATCH_CI, WATCH_ISSUES};

fn ctx<'a>(sources: &'a [SourceView], hints: &'a Hints, observe_off: bool) -> OverviewContext<'a> {
    OverviewContext {
        project: "shop",
        failure: None,
        hints,
        sources,
        observe_off,
        offset_min: 0,
    }
}

fn overview(l: &mut Ledger, sources: &[SourceView], observe_off: bool) -> String {
    let hints = Hints::default();
    let due = overview_due(&l.understanding, false).expect("an overview is due");
    prepare_overview(l, due, &ctx(sources, &hints, observe_off), NOW)
}

fn fact(summary: &str) -> FactState {
    FactState {
        digest: "d".into(),
        first_seen_ms: NOW - DAY,
        since_ms: NOW - DAY,
        summary: summary.into(),
    }
}

#[test]
fn overview_text_is_exact_for_a_full_fixture() {
    let mut l = shop();
    l.checked_at_ms.insert(WATCH_CI.into(), NOW - 60_000);
    l.facts
        .insert("issues:open".into(), fact("3 open issues; newest #41"));
    l.facts
        .insert("security_alerts:7".into(), fact("Alert 7: lodash"));
    let text = overview(&mut l, &sources(), false);
    assert_eq!(
        text,
        "I read 3 docs, 12 chats (Claude Code) and 2 infrastructure files. This is how I \
         understand shop.\n\
         \n\
         What it is: An online shop for handmade lamps; Customers who buy lamps\n\
         Built with: TypeScript with Next.js; One Next.js app\n\
         Building and testing: `npm run build`; `npm test`\n\
         How work flows: Pull requests into main, squash-merged; GitHub Actions `ci.yml` runs \
         lint and tests on every push\n\
         Releases: None: it is deployed from main, not released\n\
         Where it runs: Fly.io app `shop-web`: Runs as shop-web; `fly deploy` from the \
         `deploy.yml` workflow\n\
         How it is watched: not found\n\
         Dependencies: npm with package-lock.json; Dependabot opens npm updates weekly\n\
         Security: not found\n\
         \n\
         Right now: 1 security alert is open; 3 issues are open; CI on the default branch \
         passes.\n\
         I can see: new issues, pull requests waiting on you, CI on the default branch, loose \
         ends from sessions, releases, deployments recorded on GitHub, Dependabot pull \
         requests, dependency audits, dependency research, security alerts.\n\
         I cannot see: whether it builds and its tests pass (doppel never builds or runs \
         tests; CI shows it), how it is monitored.\n\
         I could not find: how it is monitored; how secrets are kept. If you know, tell me in \
         a reply."
    );
    // The one question opened in the same change; the project is ready.
    let q = l
        .understanding
        .question
        .as_ref()
        .expect("the question opened");
    // Its status check, and counting its errors (plan 60 P6.10).
    assert_eq!(q.items.len(), 2);
    assert_eq!(q.items[0].command, "fly status -a shop-web");
    assert_eq!(
        q.items[1].label,
        "count errors in fly app shop-web every 15 minutes"
    );
    assert_eq!(q.items[1].command, "fly logs --no-tail -a shop-web");
    assert!(l.understanding.ready());
    assert!(!l.understanding.overview.files_only);
}

#[test]
fn overview_says_what_it_can_and_cannot_see_with_reasons() {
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
            _ => {}
        }
    }
    let text = overview(&mut l, &views, false);
    let line = |head: &str| {
        text.lines()
            .find(|l| l.starts_with(head))
            .unwrap_or_else(|| panic!("no {head:?} in:\n{text}"))
            .to_string()
    };
    assert_eq!(
        line("I can see:"),
        "I can see: pull requests waiting on you, loose ends from sessions, deployments \
         recorded on GitHub, Dependabot pull requests, dependency research, security alerts."
    );
    assert_eq!(
        line("I cannot see:"),
        "I cannot see: new issues (you switched it off), whether it builds and its tests pass \
         (doppel never builds or runs tests; CI shows it), CI on the default branch (not \
         logged in to gh), releases (gh could not list releases), how it is monitored, and 1 \
         more."
    );
    // The part the question asks about is neither seen nor unseen yet.
    assert!(!text.contains("shop-web ("), "{text}");
}

#[test]
fn overview_with_no_checks_says_so_and_opens_no_question() {
    let mut l = Ledger::default();
    note(
        &mut l,
        "product.what",
        "A command-line tool for renaming photos",
        file("README.md", 1, "# rename"),
    );
    l.understanding.round.converged_ms = NOW;
    let text = overview(&mut l, &sources(), false);
    assert!(
        text.starts_with("I looked shop over. This is how I understand it.\n"),
        "{text}"
    );
    assert_eq!(
        text.lines().last(),
        Some("There is nothing I need to run to keep an eye on it.")
    );
    assert!(l.understanding.question.is_none());
    assert!(l.understanding.ready());
}

#[test]
fn observe_off_overview_says_checks_are_off() {
    let mut l = shop();
    let text = overview(&mut l, &sources(), true);
    assert_eq!(
        text.lines().last(),
        Some("Checks are switched off for this project, so I will not ask to run any.")
    );
    assert!(!text.contains("There is nothing I need to run"));
    assert!(l.understanding.question.is_none());
    assert!(l.knowledge.probes.is_empty());
    assert!(l.understanding.ready());
}

#[test]
fn the_overview_is_posted_once_and_again_only_on_study_again() {
    let mut l = Ledger::default();
    assert_eq!(
        overview_due(&l.understanding, false),
        None,
        "nothing studied yet"
    );
    assert_eq!(overview_due(&l.understanding, true), None);
    l = shop();
    assert_eq!(
        overview_due(&l.understanding, false),
        Some(OverviewDue::Studied)
    );
    overview(&mut l, &sources(), false);
    // Shown: a weekly study converging again says nothing.
    assert_eq!(overview_due(&l.understanding, false), None);
    // Study again (the owner's button) shows a fresh one once it converged.
    assert_eq!(
        overview_due(&l.understanding, true),
        Some(OverviewDue::Studied)
    );
    l.understanding.round.converged_ms = 0;
    assert_eq!(
        overview_due(&l.understanding, true),
        None,
        "not before it converged"
    );
}

#[test]
fn three_failed_studies_post_a_files_only_overview_and_make_the_project_ready() {
    let mut l = shop();
    l.understanding.round.converged_ms = 0;
    l.understanding.round.listed.clear();
    l.understanding.round.failed = FAILED_STUDIES_BEFORE_FALLBACK - 1;
    assert_eq!(overview_due(&l.understanding, false), None);
    l.understanding.round.failed = FAILED_STUDIES_BEFORE_FALLBACK;
    assert_eq!(
        overview_due(&l.understanding, false),
        Some(OverviewDue::FilesOnly)
    );

    let hints = Hints::default();
    let views = sources();
    let mut c = ctx(&views, &hints, false);
    c.failure = Some("the model did not answer");
    let text = prepare_overview(&mut l, OverviewDue::FilesOnly, &c, NOW);
    assert!(
        text.starts_with(
            "I could not finish reading shop (the model did not answer). This is what its \
             files show.\n\nWhat it is: An online shop"
        ),
        "{text}"
    );
    assert!(l.understanding.ready());
    assert!(l.understanding.overview.files_only);
    // Its checks are asked for too: they come from parts the files verified.
    assert!(l.understanding.question.is_some());
    // Once a study converges after all, the owner gets the real overview.
    assert_eq!(overview_due(&l.understanding, false), None);
    l.understanding.round.converged_ms = NOW + DAY;
    assert_eq!(
        overview_due(&l.understanding, false),
        Some(OverviewDue::Studied)
    );
    l.understanding.question = None;
    prepare_overview(
        &mut l,
        OverviewDue::Studied,
        &ctx(&views, &hints, false),
        NOW + DAY,
    );
    assert!(!l.understanding.overview.files_only);
}

#[test]
fn the_overview_retires_model_topics() {
    use crate::doppel::knowledge::KnownFact;
    use crate::doppel::origin::Origin;
    let mut l = shop();
    l.knowledge.facts.push(KnownFact {
        id: "f1".into(),
        topic: "deploy".into(),
        text: "Deployed to Fly".into(),
        origin: Origin::ModelFromProject,
        ..KnownFact::default()
    });
    overview(&mut l, &sources(), false);
    assert!(l.knowledge.facts.is_empty(), "{:?}", l.knowledge.facts);
}

#[test]
fn later_notes_only_for_where_it_runs_how_it_is_watched_and_releases() {
    let hints = Hints::default();
    let mut l = shop();
    // Before the overview there is nothing to compare with.
    assert_eq!(later_note(&mut l, &hints, NOW), None);
    overview(&mut l, &sources(), false);
    assert_eq!(later_note(&mut l, &hints, NOW), None, "nothing changed");
    // Another stage changes silently.
    note(
        &mut l,
        "stack.data",
        "Postgres on Neon",
        file("db/schema.sql", 1, "create table lamps"),
    );
    assert_eq!(later_note(&mut l, &hints, NOW + DAY), None);
    // How it is watched changed.
    part(
        &mut l,
        "observe.monitoring",
        "sentry",
        "shop-web",
        &[],
        file("sentry.client.config.ts", 2, "Sentry.init"),
    );
    assert_eq!(
        later_note(&mut l, &hints, NOW + DAY).as_deref(),
        Some("How it is watched changed: Sentry `shop-web`: Runs as shop-web.")
    );
    assert_eq!(later_note(&mut l, &hints, NOW + DAY), None, "said once");
    // Where it runs and releases at once: one row, two lines.
    note(
        &mut l,
        "deploy.environments",
        "production and staging",
        file("fly.staging.toml", 1, "app = \"shop-web-staging\""),
    );
    let id = l
        .understanding
        .entries
        .iter()
        .find(|e| e.kind() == "release.process")
        .unwrap()
        .id
        .clone();
    l.understanding.entries.retain(|e| e.id != id);
    note(
        &mut l,
        "release.process",
        "release-please tags `v*` from main",
        file(".github/workflows/release.yml", 3, "release-please"),
    );
    assert_eq!(
        later_note(&mut l, &hints, NOW + 2 * DAY).as_deref(),
        Some(
            "Where it runs changed: Fly.io app `shop-web`: Runs as shop-web; production and \
             staging; `fly deploy` from the `deploy.yml` workflow.\n\
             Releases changed: release-please tags `v*` from main."
        )
    );
}

#[test]
fn gap_question_only_for_operated_or_relied_on_projects_once_a_month() {
    let hints = Hints::default();
    let mut l = shop();
    // Before the overview: never.
    assert_eq!(gap_question(&mut l, &hints, "shop", NOW), None);
    overview(&mut l, &sources(), false);
    let asks = "I still do not know how it is monitored for shop. If you tell me, I will note it.";
    // Not on the day of the overview, and not for a project nobody relies on.
    assert_eq!(gap_question(&mut l, &hints, "shop", NOW + 2 * DAY), None);
    // Something runs for others: a deployment seen lately.
    l.situation.commitments.push(Commitment {
        id: "service:production".into(),
        kind: CommitmentKind::Service,
        subject: "production".into(),
        at_ms: NOW,
        ..Commitment::default()
    });
    assert_eq!(
        gap_question(&mut l, &hints, "shop", NOW + DAY / 2),
        None,
        "same day"
    );
    assert_eq!(
        gap_question(&mut l, &hints, "shop", NOW + 2 * DAY).as_deref(),
        Some(asks)
    );
    // At most one a month, and never the same slot within three.
    assert_eq!(gap_question(&mut l, &hints, "shop", NOW + 10 * DAY), None);
    assert_eq!(gap_question(&mut l, &hints, "shop", NOW + 40 * DAY), None);
    // Only gaps of where it runs, how it is watched and releases: the
    // missing secrets are never asked about.
    l.situation.commitments[0].support = Support::Confirmed { at_ms: NOW };
    assert_eq!(
        gap_question(&mut l, &hints, "shop", NOW + 93 * DAY).as_deref(),
        Some(asks)
    );
    assert_eq!(
        l.understanding.gap_asked.keys().collect::<Vec<_>>(),
        vec!["observe.monitoring"]
    );

    // The owner said nobody uses it: no question; a release people rely on
    // is reason enough.
    let mut l = shop();
    overview(&mut l, &sources(), false);
    l.situation.commitments.push(Commitment {
        id: "service:production".into(),
        kind: CommitmentKind::Service,
        subject: "production".into(),
        at_ms: NOW,
        support: Support::Declined { at_ms: NOW },
        ..Commitment::default()
    });
    assert_eq!(gap_question(&mut l, &hints, "shop", NOW + 2 * DAY), None);
    l.situation.commitments.push(Commitment {
        id: RELEASE_ID.into(),
        kind: CommitmentKind::Release,
        subject: "v1.2.0".into(),
        at_ms: NOW,
        support: Support::Confirmed { at_ms: NOW },
        ..Commitment::default()
    });
    assert_eq!(
        gap_question(&mut l, &hints, "shop", NOW + 2 * DAY).as_deref(),
        Some(asks)
    );
}

#[test]
fn listed_says_what_a_study_read() {
    let read = HydrationRead {
        sessions: vec![(AgentKind::ClaudeCode, 25), (AgentKind::Codex, 15)],
        docs: 12,
        infra_files: 9,
    };
    assert_eq!(
        listed(&read),
        "12 docs, 40 chats (25 Claude Code, 15 Codex) and 9 infrastructure files"
    );
    let read = HydrationRead {
        sessions: vec![(AgentKind::Codex, 1)],
        docs: 1,
        infra_files: 0,
    };
    assert_eq!(listed(&read), "1 doc and 1 chat (Codex)");
    assert_eq!(listed(&HydrationRead::default()), "");
}

#[test]
fn the_settings_view_renders_cites_gaps_and_reasons() {
    let mut l = shop();
    overview(&mut l, &sources(), false);
    let hints = Hints::default();
    let sights = crate::doppel::understanding::testkit::sights(&l, &sources(), false);
    let view = understanding_view(&l, &sights, &hints, None, NOW, 0);
    assert_eq!(view.overview_ms, Some(NOW));
    assert!(view.question.is_some());
    let deploy = view.stages.iter().find(|s| s.stage == "deploy").unwrap();
    assert_eq!(deploy.label, "Where it runs");
    let target = deploy.entries.iter().find(|e| e.slot == "targets").unwrap();
    assert_eq!(target.cites, vec!["fly.toml:1"]);
    assert_eq!(target.slot_label, "where it runs");
    assert!(target.verified);
    let fly = deploy
        .sights
        .iter()
        .find(|s| s.what == "Fly.io app `shop-web`")
        .unwrap();
    assert_eq!(fly.status, "waiting");
    let build = view.stages.iter().find(|s| s.stage == "build").unwrap();
    assert_eq!(build.sights[0].status, "not_possible");
    assert_eq!(
        build.sights[0].why.as_deref(),
        Some("doppel never builds or runs tests; CI shows it")
    );
    let observe = view.stages.iter().find(|s| s.stage == "observe").unwrap();
    assert_eq!(observe.gaps, vec!["I could not find how it is monitored."]);
    let json = serde_json::to_value(&view).unwrap();
    assert!(json["stages"][0]["entries"][0]["slotLabel"].is_string());
    assert!(json.get("overviewMs").is_some());
}
