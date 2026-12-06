//! The cold-start release test (plan 30 P3.11, the crowd's test 1): two
//! projects doppel has never seen, built from recorded `gh` and `git`
//! output and journal entries, with the clock at 4 Dec 2026 12:00 UTC. No
//! network and no model: the focus draft's answer is recorded too.
//!
//! - A, an active prototype: the developer typed two prompts about the
//!   installer on 3 Dec and committed twice; nothing is released or
//!   deployed. Two more prompts must never count: one journalled before
//!   authors were recorded, one whose author is `unknown`.
//! - B, a quiet library: v2.1.0 published on 28 Nov, one person outside
//!   the project opened pull request #41 on 2 Dec and it waits for a
//!   review; no typed prompts; the last commit was on 1 Oct.
//!
//! The tests go through the same functions the heartbeat and the picker
//! use: the inventory's `InventoryReport::apply`, the focus draft's
//! evidence, prompt and acceptance, the picker's `rank` and
//! `understood_only`, the beat's `elective`, and the look's prompt.

use raum_core::doppel::model::Fact;
use raum_core::doppel::prompt::{Follows, build_prompt};
use raum_core::doppel::select::{ProjectRanking, basis, may_start_on_its_own, pick_order, what};
use raum_core::doppel::situation::{
    Action, DraftStored, OwnCommit, QuestionAbout, RELEASE_ID, Support, WorkState,
    accept_focus_draft, build_focus_prompt, focus_evidence, parse_outside_authors,
    parse_own_commits, parse_releases,
};
use raum_core::doppel::understanding::Hints;
use raum_core::doppel::understanding::overview::{
    OverviewContext, OverviewDue, overview_due, prepare_overview,
};
use raum_core::doppel::{Rung, WorkKind};
use serde_json::json;

use super::*;
use crate::commands::doppel::pick::{rank, understood_only};
use crate::commands::doppel::situation::InventoryReport;

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;
/// 4 Dec 2026, 12:00 UTC.
const NOW: u64 = 1_796_385_600_000;
/// Midnight UTC starting 3 Dec, 2 Dec, 1 Dec and 1 Oct 2026.
const DEC_3: u64 = NOW - DAY - 12 * HOUR;
const DEC_2: u64 = DEC_3 - DAY;
const DEC_1: u64 = DEC_2 - DAY;
const OCT_1: u64 = DEC_1 - 61 * DAY;
/// A's newest typed prompt: what its focus guess rests on.
const A_TYPED_LAST: u64 = DEC_3 + 15 * HOUR;
/// When pull request #41 was opened.
const B_PR_OPENED: u64 = DEC_2 + 9 * HOUR;

/// The focus draft's recorded answer for A.
const A_FOCUS_ANSWER: &str = r#"{"reply":null,"ops":[{"op":"focus","id":null,"title":null,"why":null,"kind":"respond","evidence":["p1"],"prompt":null,"worktree":null,"note":"Get the installer working for testers"}]}"#;

/// One project as the heartbeat sees it.
struct Project {
    slug: &'static str,
    ledger: Ledger,
    journal: Vec<JournalEntry>,
    commits: Vec<OwnCommit>,
}

fn prompt(seq: u64, at_ms: u64, text: &str, author: Option<PromptAuthor>) -> JournalEntry {
    JournalEntry {
        seq,
        at_ms,
        kind: JournalKind::Prompt,
        session: "s1".into(),
        harness: Some(AgentKind::ClaudeCode),
        text: text.into(),
        author,
        ..JournalEntry::default()
    }
}

/// `git log --format=OWN_COMMITS_FORMAT` output, newest first.
fn git_log(commits: &[(&str, u64, &str)]) -> String {
    commits
        .iter()
        .map(|(hash, at_ms, subject)| {
            format!("{hash}\u{1f}{}\u{1f}Ada\u{1f}{subject}", at_ms / 1000)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The inventory pass of a beat, from recorded reads.
fn take_inventory(
    ledger: &mut Ledger,
    releases: Result<serde_json::Value, &str>,
    authors: Result<serde_json::Value, &str>,
    commits: Result<&[OwnCommit], &str>,
    sessions: Result<u64, &str>,
) {
    InventoryReport {
        at_ms: NOW,
        deployments: match &releases {
            Ok(_) => Ok(Vec::new()),
            Err(why) => Err((*why).to_string()),
        },
        releases: releases
            .map(|json| parse_releases(&json))
            .map_err(str::to_string),
        authors: authors
            .map(|json| parse_outside_authors(&json, NOW))
            .map_err(str::to_string),
        commits: commits.map(<[OwnCommit]>::to_vec).map_err(str::to_string),
        newest_session_ms: sessions.map_err(str::to_string),
    }
    .apply(&mut ledger.situation);
}

/// The overview was shown two days ago: the project is understood, so
/// selection is what is tested.
fn understood(ledger: &mut Ledger) {
    ledger.understanding.overview.shown_ms = NOW - 2 * DAY;
}

/// A, with or without its overview, and its focus drafted when the beat
/// would draft one.
fn project_a(slug: &'static str, overview: bool) -> Project {
    let journal = vec![
        prompt(
            1,
            DEC_1 + 10 * HOUR,
            "rewrite the docs site in Astro",
            // Journalled before authors were recorded.
            None,
        ),
        prompt(
            2,
            DEC_2 + 11 * HOUR,
            "migrate the database to Postgres",
            Some(PromptAuthor::Unknown),
        ),
        prompt(
            3,
            DEC_3 + 9 * HOUR,
            "a tester can't get past installation on Intel Macs, find out why the installer fails",
            Some(PromptAuthor::Typed),
        ),
        prompt(
            4,
            A_TYPED_LAST,
            "make the install script print what it is doing",
            Some(PromptAuthor::Typed),
        ),
    ];
    let commits = parse_own_commits(
        &git_log(&[
            ("b2c3d4e", DEC_3 + 11 * HOUR, "install.sh: verbose mode"),
            ("a1b2c3d", DEC_2 + 16 * HOUR, "installer: check arch"),
        ]),
        NOW,
    );
    let mut ledger = Ledger::default();
    if overview {
        understood(&mut ledger);
    }
    ledger.activity.record_turn(DEC_3 + 9 * HOUR);
    ledger.activity.record_turn(A_TYPED_LAST);
    take_inventory(
        &mut ledger,
        Ok(json!([])),
        Ok(json!([])),
        Ok(commits.as_slice()),
        Ok(0),
    );
    let mut project = Project {
        slug,
        ledger,
        journal,
        commits,
    };
    draft_focus(&mut project);
    project
}

fn project_b() -> Project {
    let commits = parse_own_commits(
        &git_log(&[("c3d4e5f", OCT_1 + 14 * HOUR, "docs: changelog for v2.1.0")]),
        NOW,
    );
    let mut ledger = Ledger::default();
    understood(&mut ledger);
    take_inventory(
        &mut ledger,
        Ok(json!([{
            "tagName": "v2.1.0",
            "publishedAt": "2026-11-28T10:00:00Z",
            "isDraft": false,
            "isPrerelease": false
        }])),
        Ok(json!([{
            "number": 41,
            "author_association": "NONE",
            "user": { "login": "lee", "type": "User" },
            "created_at": "2026-12-02T09:00:00Z",
            "pull_request": {}
        }])),
        Ok(commits.as_slice()),
        Ok(0),
    );
    // The pull requests watch reported #41 an hour ago; it was opened on
    // 2 Dec.
    ledger.reconcile_facts(
        &["pull_requests"],
        &[Fact {
            key: "pull_requests:review:41".into(),
            watch: "pull_requests".into(),
            summary: "Review requested: #41".into(),
            detail: String::new(),
            since_ms: B_PR_OPENED,
        }],
        NOW - HOUR,
    );
    let mut project = Project {
        slug: "b",
        ledger,
        journal: Vec::new(),
        commits,
    };
    draft_focus(&mut project);
    project
}

/// D: nothing could be read, so nothing is known.
fn project_d() -> Project {
    let mut ledger = Ledger::default();
    understood(&mut ledger);
    take_inventory(
        &mut ledger,
        Err("gh is not signed in"),
        Err("gh is not signed in"),
        Err("not a git repository"),
        Err("the transcripts could not be listed"),
    );
    Project {
        slug: "d",
        ledger,
        journal: Vec::new(),
        commits: Vec::new(),
    }
}

/// The beat's focus draft with the recorded answer, when the beat would
/// draft (`elective`, `focus_draft_due`). Returns the draft's prompt.
fn draft_focus(project: &mut Project) -> Option<String> {
    let cfg = DoppelConfig::default();
    if !elective(&project.ledger, &cfg, NOW).focus_draft {
        return None;
    }
    let lines = focus_evidence(&project.journal, &project.commits, |_| false, NOW);
    let situation = &mut project.ledger.situation;
    if !situation.focus_draft_due(&lines, false, Pace::Full, NOW) {
        return None;
    }
    let prompt = build_focus_prompt(project.slug, &lines, NOW, 0)?;
    situation.last_draft_ms = NOW;
    let ops: DoppelOps = serde_json::from_str(A_FOCUS_ANSWER).unwrap();
    let focus = accept_focus_draft(&ops, &lines, NOW)?;
    assert_eq!(situation.store_focus_draft(focus, NOW), DraftStored::New);
    Some(prompt)
}

/// What the picker ranks for the project: its `rank`, then the
/// understanding gate.
fn ranked(project: &Project) -> Vec<Selection> {
    let ledger = &project.ledger;
    let all = rank(ledger, &DoppelConfig::default(), &[], NOW, 0);
    understood_only(all, ledger.understanding.ready())
}

fn top(project: &Project) -> Selection {
    ranked(project)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{} has something to do", project.slug))
}

/// The look's prompt as `plan()` builds it, for `selection` (none: a look
/// something new started).
fn look_prompt(project: &Project, selection: Option<&Selection>) -> String {
    let ledger = &project.ledger;
    let stands = ledger
        .situation
        .prompt_lines(ledger.work_state(NOW), NOW, 0);
    build_prompt(&ObserverContext {
        project_name: project.slug,
        project_root: "/repo",
        ledger,
        sessions: &[],
        journal: &[],
        urgent_journal: &[],
        git: "",
        max_open: 5,
        can_read_repo: true,
        global_instructions: &[],
        repo_instructions: &[],
        thread: &[],
        may_research: false,
        may_fix: false,
        on_its_own: &[],
        now_ms: NOW,
        playbook: "",
        texts_approved: false,
        selection,
        situation: &stands,
        understanding: &[],
        cfg: None,
        follows: Follows::default(),
    })
}

#[test]
fn cold_start_two_projects_pick_different_work() {
    let (a, b) = (project_a("a", true), project_b());

    let picked_a = ranked(&a);
    assert_eq!(picked_a.len(), 1, "{picked_a:#?}");
    let a_pick = &picked_a[0];
    assert_eq!(a_pick.rung, Rung::Focus);
    assert_eq!(a_pick.action, Action::Look);
    assert!(a_pick.guess, "a focus drafted from prompts is a guess");
    assert_eq!(a_pick.kind, WorkKind::Respond);
    assert_eq!(
        a_pick.reason,
        "a guess from what you typed on 3 Dec: you are working toward \
         “Get the installer working for testers”"
    );
    assert_eq!(a_pick.evidence_at_ms, A_TYPED_LAST);

    let picked_b = ranked(&b);
    assert_eq!(picked_b.len(), 1, "{picked_b:#?}");
    let b_pick = &picked_b[0];
    assert_eq!(b_pick.rung, Rung::Demand);
    assert_eq!(b_pick.action, Action::Look);
    assert!(!b_pick.guess);
    assert_eq!(b_pick.kind, WorkKind::Respond);
    assert_eq!(
        b_pick.reason,
        "pull request #41, opened on 2 Dec, waits for your review"
    );
    assert_eq!(b_pick.evidence_at_ms, B_PR_OPENED);

    assert_ne!(a_pick, b_pick);
}

#[test]
fn cold_start_only_typed_prompts_reach_the_draft() {
    let mut a = project_a("a", true);
    let lines = focus_evidence(&a.journal, &a.commits, |_| false, NOW);
    let ids: Vec<&str> = lines.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(ids, ["p1", "p2", "c1", "c2"]);

    // The draft a fresh beat sends (the stored one is moved aside so the
    // same evidence is drafted again).
    a.ledger.situation.focus = None;
    a.ledger.situation.last_draft_ms = 0;
    let prompt = draft_focus(&mut a).expect("A has two typed prompts and two commits");
    for shown in [
        "[p1] 3 Dec: \"make the install script print what it is doing\"",
        "[p2] 3 Dec: \"a tester can't get past installation on Intel Macs, find out why the installer fails\"",
        "[c1] 3 Dec: install.sh: verbose mode",
        "[c2] 2 Dec: installer: check arch",
    ] {
        assert!(prompt.contains(shown), "{shown} missing from\n{prompt}");
    }
    for never in ["Astro", "Postgres"] {
        assert!(
            !prompt.contains(never),
            "{never} reached the draft:\n{prompt}"
        );
    }
    // What the guess rests on is what it cited, nothing else.
    let focus = a.ledger.situation.focus.as_ref().unwrap();
    assert_eq!(focus.evidence.len(), 1);
    assert_eq!(
        focus.evidence[0].excerpt,
        "make the install script print what it is doing"
    );
}

#[test]
fn cold_start_prompts_say_this_run() {
    let (a, b) = (project_a("a", true), project_b());
    for project in [&a, &b] {
        let selection = top(project);
        let p = look_prompt(project, Some(&selection));
        let run = format!(
            "# Project\n{} — /repo\n\n# This run\nThis run: {}, because {}.\n{}\n",
            project.slug,
            what(&selection),
            selection.because,
            basis(&selection)
        );
        assert!(p.starts_with(&run), "{}:\n{p}", project.slug);
    }

    let pa = look_prompt(&a, Some(&top(&a)));
    assert!(
        pa.contains(
            "This run: take one step toward what the developer is working toward, because it is \
             a guess from what the developer typed on 3 Dec that they are working toward \
             “Get the installer working for testers”.\nThis focus is a guess from what the \
             developer typed, not something they told you. Propose at most one cheap, read-only \
             next step, and do not ask for a fix.\n"
        ),
        "{pa}"
    );
    assert!(
        pa.contains(
            "- Working toward: \"Get the installer working for testers\" (a guess from what the \
             developer typed on 3 Dec; not confirmed)\n"
        ),
        "{pa}"
    );

    let pb = look_prompt(&b, Some(&top(&b)));
    assert!(
        pb.contains(
            "This run: help someone who is waiting, because pull request #41, opened on 2 Dec, \
             waits for the developer's review.\n"
        ),
        "{pb}"
    );
    assert!(
        pb.contains(
            "# Where this project stands\n- Published: v2.1.0 on 28 Nov (not known whether \
             people rely on it)\n- Working toward: not known\n- Work: last worked on 1 Oct\n"
        ),
        "{pb}"
    );
}

#[test]
fn cold_start_needs_no_answers() {
    let mut b = project_b();
    let release = b.ledger.situation.commitment(RELEASE_ID).unwrap();
    assert_eq!(release.subject, "v2.1.0");
    assert_eq!(release.support, Support::Unasked);
    // Counted for the owner, never taken as people relying on it.
    let outside = b.ledger.situation.inventory.outside.unwrap();
    assert_eq!((outside.people, outside.newest_number), (1, 41));
    assert!(!b.ledger.situation.release_supported());

    let before = ranked(&b);
    let question = b
        .ledger
        .situation
        .next_question(NOW, b.ledger.files_say_deployed(), 0)
        .expect("the release question is offered");
    assert_eq!(question.about, QuestionAbout::Release);
    b.ledger.situation.put_question(question.clone());
    // Asked and not answered: still unasked, and the same work.
    let release = b.ledger.situation.commitment(RELEASE_ID).unwrap();
    assert_eq!(release.support, Support::Unasked);
    assert_eq!(ranked(&b), before);

    // Whatever the answer, the waiting pull request is still the work.
    for yes in [true, false] {
        let mut answered = project_b();
        answered.ledger.situation.put_question(question.clone());
        answered
            .ledger
            .situation
            .answer(&question.id, yes, NOW, 0)
            .unwrap();
        assert_eq!(ranked(&answered), before, "answered {yes}");
    }
    // A never had a question to answer.
    let a = project_a("a", true);
    assert!(
        a.ledger
            .situation
            .next_question(NOW, a.ledger.files_say_deployed(), 0)
            .is_none()
    );
    assert_eq!(top(&a).rung, Rung::Focus);
}

#[test]
fn cold_start_default_permissions_start_nothing() {
    let cfg = DoppelConfig::default();
    assert_eq!(
        (cfg.research, cfg.fix, cfg.observe),
        (Autonomy::Ask, Autonomy::Ask, Autonomy::Ask)
    );
    let (a, b) = (project_a("a", true), project_b());

    let a_pick = top(&a);
    assert!(!may_start_on_its_own(Some(&a_pick)));
    for autonomy in [cfg.research, cfg.fix, cfg.observe, Autonomy::Auto] {
        assert!(
            !runs_on_its_own(autonomy, false, a_pick.guess, true),
            "a guess starts nothing on its own, even at {autonomy:?}"
        );
    }

    let b_pick = top(&b);
    assert!(may_start_on_its_own(Some(&b_pick)));
    for autonomy in [cfg.research, cfg.fix, cfg.observe] {
        assert!(!runs_on_its_own(autonomy, false, b_pick.guess, true));
        assert!(recommends(autonomy, false), "on Ask it recommends at most");
    }
}

#[test]
fn cold_start_identical_evidence_same_choice() {
    let (a, c) = (project_a("a", true), project_a("c", true));
    assert_eq!(ranked(&c), ranked(&a));
    assert_eq!(c.ledger.situation, a.ledger.situation);
}

#[test]
fn cold_start_no_evidence_is_focus_unknown() {
    let d = project_d();
    assert_eq!(d.ledger.work_state(NOW), WorkState::Unknown);
    assert!(ranked(&d).is_empty(), "nothing to go on, nothing picked");
    let p = look_prompt(&d, None);
    assert!(!p.contains("# This run"), "{p}");
    assert!(
        p.contains(
            "# Where this project stands\n- Working toward: not known\n- Work: could not tell\n"
        ),
        "{p}"
    );
    // What could not be read is said as such, never as "nothing there".
    let blind = &d.ledger.situation.inventory.blind;
    for source in ["releases", "deployments", "authors", "git", "sessions"] {
        assert!(blind.contains_key(source), "{source} {blind:?}");
    }
}

#[test]
fn cold_start_pick_order_b_then_a() {
    let (a, b) = (project_a("a", true), project_b());
    let (ra, rb) = (ranked(&a), ranked(&b));
    let projects = [
        ProjectRanking {
            slug: "a",
            ranked: &ra,
            last_elective_ms: a.ledger.situation.last_elective_ms,
        },
        ProjectRanking {
            slug: "b",
            ranked: &rb,
            last_elective_ms: b.ledger.situation.last_elective_ms,
        },
    ];
    let order = pick_order(&projects);
    let expected = vec![
        ("b".to_string(), rb[0].clone()),
        ("a".to_string(), ra[0].clone()),
    ];
    assert_eq!(order, expected);
    // Whatever order the projects come in.
    let reversed = [projects[1], projects[0]];
    assert_eq!(pick_order(&reversed), expected);
}

#[test]
fn cold_start_selection_round_trips_in_run_record() {
    let mut a = project_a("a", true);
    let selection = top(&a);
    a.ledger.record_run(RunRecord {
        id: "r1".into(),
        at_ms: NOW,
        selection: Some(selection.clone()),
        elective: true,
        ..RunRecord::default()
    });
    a.ledger.situation.note_pick(&selection, true, NOW);
    let json = serde_json::to_string(&a.ledger).unwrap();
    let back: Ledger = serde_json::from_str(&json).unwrap();
    let run = back.runs.iter().find(|r| r.id == "r1").unwrap();
    assert_eq!(run.selection.as_ref(), Some(&selection));
    assert!(run.elective);
    assert_eq!(back.situation, a.ledger.situation);
    // Picked today: not picked again the same day.
    let again = Project { ledger: back, ..a };
    assert!(ranked(&again).is_empty());
}

/// Plan 25's gate on the cold start: before doppel has shown its overview
/// of A, no focus is drafted and no elective look starts; once a study
/// converged and the overview is posted, the draft runs and the look comes.
#[test]
fn cold_start_waits_for_the_overview() {
    let cfg = DoppelConfig::default();
    let mut a = project_a("a", false);
    assert!(!a.ledger.understanding.ready());
    assert!(!elective(&a.ledger, &cfg, NOW).focus_draft);
    assert!(
        a.ledger.situation.focus.is_none(),
        "no draft before the overview"
    );
    assert!(ranked(&a).is_empty());
    // Even with a guess in hand, the picker keeps only due work until then.
    let guessed = project_a("a", true);
    assert!(understood_only(ranked(&guessed), false).is_empty());

    // A recorded study converged: the overview is due and posted.
    a.ledger.understanding.round.converged_ms = NOW - HOUR;
    let due = overview_due(&a.ledger.understanding, false);
    assert_eq!(due, Some(OverviewDue::Studied));
    let text = prepare_overview(
        &mut a.ledger,
        OverviewDue::Studied,
        &OverviewContext {
            project: "a",
            failure: None,
            hints: &Hints::default(),
            sources: &[],
            observe_off: false,
            offset_min: 0,
        },
        NOW,
    );
    assert!(!text.is_empty());
    assert!(a.ledger.understanding.ready());

    // Then the focus draft runs and the elective look comes.
    assert!(elective(&a.ledger, &cfg, NOW).focus_draft);
    assert!(draft_focus(&mut a).is_some());
    let pick = top(&a);
    assert_eq!((pick.rung, pick.guess), (Rung::Focus, true));
    assert_eq!(pick, top(&guessed));
}
