//! Episodes captured where they happen (plan 70, L1), and the reflection
//! that learns from them (L3).

use raum_core::agent::{AgentKind, SessionId};
use raum_core::agent_state::PromptUpdated;
use raum_core::config::{DoppelConfig, TrackedSession};
use raum_core::doppel::harness::HARNESSES;
use raum_core::doppel::ledger::claim_marker;
use raum_core::doppel::{
    ActivityKind, Cited, DismissReason, DoppelItem, DoppelOp, DoppelOps, EpisodeKind, ItemKind,
    ItemStatus, Lesson, LessonState, PromptAuthor, REFLECT_OPS, Refusal, RunUsage,
};

use super::*;
use crate::commands::doppel::{ask_research, dismiss_item, forget_lesson, snooze_item, start_item};

const SLUG: &str = "p";

fn service() -> (tempfile::TempDir, DoppelService) {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    (dir, svc)
}

fn card(id: &str, title: &str) -> DoppelItem {
    DoppelItem {
        id: id.into(),
        title: title.into(),
        kind: ItemKind::Gap,
        watch: Some("ci".into()),
        status: ItemStatus::Open,
        created_at_ms: now_ms(),
        updated_at_ms: now_ms(),
        ..DoppelItem::default()
    }
}

fn with_cards(svc: &DoppelService, ids: &[&str]) {
    svc.mutate(SLUG, |ledger, _| {
        for id in ids {
            ledger.items.push(card(id, &format!("Card {id}")));
        }
        ledger.lessons.push(Lesson {
            id: "l1".into(),
            text: "Keeps CI green before anything else".into(),
            kind: "values".into(),
            ..Lesson::default()
        });
        true
    });
}

/// `(verdict, subject)` of the project's clicks, oldest first.
fn clicks(svc: &DoppelService) -> Vec<(String, String)> {
    let mut out: Vec<_> = svc
        .store()
        .episodes_since(SLUG, 0, &[EpisodeKind::Click], 100)
        .into_iter()
        .map(|e| (e.verdict.unwrap_or_default(), e.subject.unwrap_or_default()))
        .collect();
    out.reverse();
    out
}

fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
        .collect()
}

#[test]
fn clicks_record_their_action() {
    let (_dir, svc) = service();
    with_cards(&svc, &["c1", "c2", "c3", "c4", "c5", "c6"]);

    assert!(dismiss_item(&svc, SLUG, "c1", DismissReason::NotWanted));
    assert!(dismiss_item(&svc, SLUG, "c2", DismissReason::Wrong));
    assert!(dismiss_item(&svc, SLUG, "c3", DismissReason::AlreadyDone));
    assert!(snooze_item(&svc, SLUG, "c4", 2));
    assert!(start_item(&svc, SLUG, "c5", Some(AgentKind::Codex), None));
    ask_research(&svc, SLUG, "c6");
    clicked_on_card(&svc, SLUG, "c6", "fix");
    forget_lesson(&svc, SLUG, "l1");
    assert_eq!(
        clicks(&svc),
        pairs(&[
            ("dismiss", "c1"),
            ("dismiss_wrong", "c2"),
            ("already_done", "c3"),
            ("snooze", "c4"),
            ("started", "c5"),
            ("research", "c6"),
            ("fix", "c6"),
            ("forget", "l1"),
        ])
    );
    // Each is the developer's click, with the card's title and category.
    let newest = svc.store().episodes_since(SLUG, 0, &[], 100);
    assert!(newest.iter().all(|e| e.actor == Actor::Developer));
    let dismissed = newest
        .iter()
        .find(|e| e.subject.as_deref() == Some("c1"))
        .unwrap();
    assert_eq!(dismissed.text, "Card c1");
    assert_eq!(dismissed.category.as_deref(), Some("ci"));
    let forgot = newest
        .iter()
        .find(|e| e.subject.as_deref() == Some("l1"))
        .unwrap();
    assert_eq!(forgot.text, "Keeps CI green before anything else");
}

#[test]
fn a_click_that_changed_nothing_is_not_kept() {
    let (_dir, svc) = service();
    with_cards(&svc, &["c1"]);
    // No such card, and a lesson that is not there.
    assert!(!dismiss_item(&svc, SLUG, "zz", DismissReason::NotWanted));
    ask_research(&svc, SLUG, "zz");
    clicked_on_card(&svc, SLUG, "zz", "fix");
    forget_lesson(&svc, SLUG, "l9");
    // Snoozing a card that is already closed changes nothing.
    assert!(dismiss_item(&svc, SLUG, "c1", DismissReason::NotWanted));
    assert!(!snooze_item(&svc, SLUG, "c1", 2));
    assert!(!start_item(&svc, SLUG, "c1", None, None));
    assert_eq!(clicks(&svc), pairs(&[("dismiss", "c1")]));
}

#[test]
fn prompts_are_never_copied_into_episodes() {
    let (_dir, svc) = service();
    with_cards(&svc, &["a1b2c3"]);
    let session = TrackedSession {
        session_id: "raum-claude-1".into(),
        project_slug: Some(SLUG.into()),
        worktree_id: None,
        opencode_port: None,
        kind: AgentKind::ClaudeCode,
        created_at_unix_ms: 1,
        last_state: None,
        last_state_at_unix_ms: None,
        last_state_acked: false,
        last_prompt_text: None,
        last_prompt_at_unix_ms: None,
        last_prompt_author: None,
        harness_session_id: None,
    };
    let text = format!("{} keep the old parser, always", claim_marker("a1b2c3"));
    let update = PromptUpdated {
        session_id: SessionId("raum-claude-1".into()),
        harness: AgentKind::ClaudeCode,
        text: text.clone(),
        submitted_at_ms: 10,
        author: PromptAuthor::Typed,
    };
    assert_eq!(
        svc.note_prompt(&DoppelConfig::default(), &session, &update)
            .as_deref(),
        Some(SLUG)
    );
    // The marker claimed the card, the journal kept the prompt as typed …
    let ledger = svc.ledger(SLUG);
    assert_eq!(ledger.items[0].status, ItemStatus::Claimed);
    let typed = svc.store().typed_prompts_since(SLUG, 0, 10);
    assert_eq!(typed.len(), 1);
    assert_eq!(typed[0].text, text);
    // … and nothing of it became an episode.
    assert!(svc.store().episodes_since(SLUG, 0, &[], 10).is_empty());
}

#[test]
fn acts_are_doppels_or_an_agents_own() {
    let (_dir, svc) = service();
    with_cards(&svc, &["c1"]);
    acted_on_card(&svc, SLUG, "c1", Actor::Doppel, "fix", Some("raum-codex-2"));
    acted_on_card(
        &svc,
        SLUG,
        "c1",
        Actor::Agent,
        "claim",
        Some("raum-codex-3"),
    );
    acted(&svc, SLUG, "pr:42", "Bump serde", "merge");
    let acts = svc.store().episodes_since(SLUG, 0, &[EpisodeKind::Act], 10);
    let got: Vec<_> = acts
        .iter()
        .rev()
        .map(|e| {
            (
                e.actor,
                e.verdict.as_deref().unwrap_or_default(),
                e.session.as_deref(),
                e.subject.as_deref().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (Actor::Doppel, "fix", Some("raum-codex-2"), "c1"),
            (Actor::Agent, "claim", Some("raum-codex-3"), "c1"),
            (Actor::Doppel, "merge", None, "pr:42"),
        ]
    );
    assert!(
        svc.store()
            .episodes_since(SLUG, 0, &[EpisodeKind::Click], 10)
            .is_empty()
    );
}

// The reflection (L3).

const DAY: u64 = 24 * 60 * 60 * 1000;

/// The developer typed `text` into session `id` at `at_ms`.
fn typed_prompt(svc: &DoppelService, id: &str, at_ms: u64, text: &str) {
    let session = TrackedSession {
        session_id: id.into(),
        project_slug: Some(SLUG.into()),
        worktree_id: None,
        opencode_port: None,
        kind: AgentKind::ClaudeCode,
        created_at_unix_ms: 1,
        last_state: None,
        last_state_at_unix_ms: None,
        last_state_acked: false,
        last_prompt_text: None,
        last_prompt_at_unix_ms: None,
        last_prompt_author: None,
        harness_session_id: None,
    };
    let update = PromptUpdated {
        session_id: SessionId(id.into()),
        harness: AgentKind::ClaudeCode,
        text: text.into(),
        submitted_at_ms: at_ms,
        author: PromptAuthor::Typed,
    };
    assert!(
        svc.note_prompt(&DoppelConfig::default(), &session, &update)
            .is_some()
    );
}

fn output(ops: Vec<DoppelOp>) -> HeadlessOutput {
    HeadlessOutput {
        ops: DoppelOps {
            ops,
            ..DoppelOps::default()
        },
        usage: RunUsage::default(),
    }
}

fn reflecting() -> RunRecord {
    RunRecord {
        kind: Some(ActivityKind::Reflecting),
        study: true,
        ..RunRecord::default()
    }
}

#[test]
fn reflect_runs_as_digest() {
    let scratch = tempfile::tempdir().unwrap();
    for h in HARNESSES {
        let kind = h.kind();
        let model = default_observer_model(kind);
        let Some(spec) = reflect_spec(kind, model.as_ref(), "PROMPT", scratch.path()) else {
            // A harness with no safe default model runs no reflection.
            assert!(model.is_none(), "{kind:?}");
            continue;
        };
        let digest = headless_spec(
            kind,
            HeadlessMode::Digest {
                schema: &reflect_ops_schema(),
            },
            model.as_ref(),
            REFLECT_SYSTEM_PROMPT,
            "PROMPT",
            scratch.path(),
            scratch.path(),
        )
        .unwrap();
        // The same shape every_harness_runs_every_shape_read_only checks
        // for each harness: no tools, nothing online, no project root.
        assert_eq!(spec, digest, "{kind:?}");
        assert_eq!(spec.cwd, scratch.path(), "{kind:?}");
        assert!(!spec.reads_repo, "{kind:?}");
    }
    // It may answer only with lesson ops.
    let schema = reflect_ops_schema();
    assert_eq!(
        schema["properties"]["ops"]["items"]["properties"]["op"]["enum"],
        serde_json::json!(REFLECT_OPS)
    );
}

#[test]
fn two_sessions_on_two_days_make_one_candidate_lesson_without_a_card_verdict() {
    let (_dir, svc) = service();
    let now = now_ms();
    typed_prompt(
        &svc,
        "raum-claude-1",
        now - 3 * DAY,
        "add retry to the queue worker",
    );
    typed_prompt(
        &svc,
        "raum-claude-1",
        now - 3 * DAY + 1,
        "no, use bun here, not npm",
    );
    typed_prompt(&svc, "raum-claude-2", now - DAY, "again: bun, not npm");
    // Due without any card verdict: what the developer typed is enough.
    assert!(svc.store().verdicts_since(SLUG, 0).is_empty());
    assert!(reflection_due(&svc, SLUG, now));

    let ledger = svc.ledger(SLUG);
    let (shown, said) = reflect_input(svc.store(), SLUG, &ledger, now);
    assert!(said.is_empty());
    let seqs: Vec<u64> = shown.prompts.iter().map(|p| p.seq).collect();
    assert_eq!(seqs.len(), 3);
    let cites = [seqs[1], seqs[2]];
    let lesson = DoppelOp {
        op: "lesson".into(),
        note: Some("Runs the project with bun, never npm".into()),
        kind: Some("habit".into()),
        mode: Some("project".into()),
        evidence: Some(cites.iter().map(|s| format!("P{s}")).collect()),
        ..DoppelOp::default()
    };
    settle_reflection(&svc, SLUG, Ok(output(vec![lesson])), &shown, reflecting());

    let ledger = svc.ledger(SLUG);
    assert_eq!(ledger.lessons.len(), 1);
    let learned = &ledger.lessons[0];
    assert_eq!(learned.state, LessonState::Candidate);
    assert_eq!(
        learned.evidence,
        cites.iter().map(|&s| Cited::Prompt(s)).collect::<Vec<_>>()
    );
    assert_eq!(ledger.runs.last().unwrap().outcome, RunOutcome::Changed);
    // Thought over: not due again until the developer does more.
    assert!(ledger.last_reflect_ms > 0);
    assert!(!reflection_due(&svc, SLUG, now_ms()));
}

#[test]
fn no_learned_bubble_is_posted() {
    let (_dir, svc) = service();
    let now = now_ms();
    typed_prompt(&svc, "raum-claude-1", now - 2 * DAY, "use bun, not npm");
    typed_prompt(&svc, "raum-claude-2", now - DAY, "bun, please, not npm");
    let ledger = svc.ledger(SLUG);
    let (shown, _) = reflect_input(svc.store(), SLUG, &ledger, now);
    let evidence = shown
        .prompts
        .iter()
        .map(|p| format!("P{}", p.seq))
        .collect();
    let lesson = DoppelOp {
        op: "lesson".into(),
        note: Some("Uses bun, never npm".into()),
        kind: Some("habit".into()),
        mode: Some("developer".into()),
        evidence: Some(evidence),
        ..DoppelOp::default()
    };
    settle_reflection(&svc, SLUG, Ok(output(vec![lesson])), &shown, reflecting());
    assert_eq!(svc.ledger(SLUG).lessons.len(), 1);
    assert!(
        svc.store().read_thread(SLUG, 100).is_empty(),
        "a reflection says nothing in the chat"
    );
}

#[test]
fn the_old_add_op_from_reflection_is_rejected() {
    let (_dir, svc) = service();
    let add = DoppelOp {
        op: "add".into(),
        title: Some("Split the settings page".into()),
        why: Some("It is long".into()),
        kind: Some("gap".into()),
        watch: Some("ideas".into()),
        ..DoppelOp::default()
    };
    let shown = Shown::default();
    let mut probe = Ledger::default();
    let report = learning::apply_learning_ops(
        &mut probe,
        &DoppelOps {
            ops: vec![add.clone()],
            ..DoppelOps::default()
        },
        &shown,
        now_ms(),
    );
    assert_eq!(report.outcomes[0].result, Err(Refusal::NotHere));

    settle_reflection(&svc, SLUG, Ok(output(vec![add])), &shown, reflecting());
    let ledger = svc.ledger(SLUG);
    assert!(ledger.items.is_empty(), "a reflection adds no cards");
    assert_eq!(ledger.runs.last().unwrap().outcome, RunOutcome::Nothing);
}

#[test]
fn a_failed_reflection_changes_nothing_and_is_retried_later() {
    let (_dir, svc) = service();
    let now = now_ms();
    typed_prompt(&svc, "raum-claude-1", now - DAY, "use bun");
    settle_reflection(
        &svc,
        SLUG,
        Err("timed out".into()),
        &Shown::default(),
        reflecting(),
    );
    let ledger = svc.ledger(SLUG);
    assert_eq!(ledger.last_reflect_ms, 0);
    assert!(ledger.reflect_retry_at_ms > now);
    assert_eq!(ledger.runs.last().unwrap().outcome, RunOutcome::Failed);
    assert!(!reflection_due(&svc, SLUG, now_ms()));
}

#[test]
fn reflect_input_reads_only_what_the_developer_did() {
    let (_dir, svc) = service();
    with_cards(&svc, &["c1"]);
    let now = now_ms();
    typed_prompt(&svc, "raum-claude-1", now - DAY, "keep the old parser");
    // Typed long ago: past the 30 days a reflection reads.
    typed_prompt(&svc, "raum-claude-1", now - 40 * DAY, "an old habit");
    // Another session's message, and doppel's own launch prompt.
    let session = TrackedSession {
        session_id: "raum-codex-2".into(),
        project_slug: Some(SLUG.into()),
        worktree_id: None,
        opencode_port: None,
        kind: AgentKind::Codex,
        created_at_unix_ms: 1,
        last_state: None,
        last_state_at_unix_ms: None,
        last_state_acked: false,
        last_prompt_text: None,
        last_prompt_at_unix_ms: None,
        last_prompt_author: None,
        harness_session_id: None,
    };
    for author in [
        PromptAuthor::Agent,
        PromptAuthor::Doppel,
        PromptAuthor::Unknown,
    ] {
        let update = PromptUpdated {
            session_id: SessionId("raum-codex-2".into()),
            harness: AgentKind::Codex,
            text: format!("not typed ({author:?})"),
            submitted_at_ms: now - DAY,
            author,
        };
        svc.note_prompt(&DoppelConfig::default(), &session, &update);
    }
    assert!(dismiss_item(&svc, SLUG, "c1", DismissReason::NotWanted));
    // doppel acting on its own is not the developer's.
    acted(&svc, SLUG, "pr:7", "Bump serde", "merge");
    svc.post(
        SLUG,
        ThreadRole::User,
        "only production matters to me",
        None,
    );
    svc.post(SLUG, ThreadRole::Doppel, "Noted.", None);

    let ledger = svc.ledger(SLUG);
    let (shown, said) = reflect_input(svc.store(), SLUG, &ledger, now_ms());
    let texts: Vec<&str> = shown.prompts.iter().map(|p| p.text.as_str()).collect();
    assert_eq!(texts, ["keep the old parser"]);
    let clicks: Vec<_> = shown
        .episodes
        .iter()
        .map(|e| e.verdict.as_deref().unwrap_or_default())
        .collect();
    assert_eq!(clicks, ["dismiss"]);
    assert_eq!(shown.said.len(), 1);
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].message.text, "only production matters to me");
}

fn tracked(id: &str, kind: AgentKind, project: &str) -> TrackedSession {
    TrackedSession {
        session_id: id.into(),
        project_slug: Some(project.into()),
        worktree_id: None,
        opencode_port: None,
        kind,
        created_at_unix_ms: 1,
        last_state: None,
        last_state_at_unix_ms: None,
        last_state_acked: false,
        last_prompt_text: None,
        last_prompt_at_unix_ms: None,
        last_prompt_author: None,
        harness_session_id: None,
    }
}

#[test]
fn a_repeated_instruction_becomes_one_question_and_the_answer_is_a_click() {
    let (_dir, svc) = service();
    let now = now_ms();
    typed_prompt(&svc, "raum-claude-1", now - 3 * DAY, "use bun, not npm");
    typed_prompt(
        &svc,
        "raum-claude-1",
        now - 3 * DAY + 1,
        "bun please, not npm",
    );
    typed_prompt(&svc, "raum-claude-2", now - DAY, "again: use bun, not npm");

    // The agents in use: the project's sessions and what typed prompts ran on.
    let sessions = vec![
        tracked("raum-codex-1", AgentKind::Codex, SLUG),
        tracked("raum-oc-1", AgentKind::OpenCode, "another-project"),
    ];
    let in_use: Vec<AgentKind> = harnesses_in_use(svc.store(), SLUG, &sessions, None, now)
        .iter()
        .map(|h| h.kind())
        .collect();
    assert_eq!(in_use, vec![AgentKind::Codex, AgentKind::ClaudeCode]);
    // Nothing yet: the project's default.
    let fresh = harnesses_in_use(
        svc.store(),
        "nothing-here",
        &[],
        Some(AgentKind::OpenCode),
        now,
    );
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].kind(), AgentKind::OpenCode);

    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("CLAUDE.md"), "@AGENTS.md\n").unwrap();
    std::fs::write(root.path().join("AGENTS.md"), "# Agents\n").unwrap();
    let target = target_for(svc.store(), SLUG, root.path(), &sessions, None, now);
    assert_eq!(target.path, "AGENTS.md");
    assert!(target.unseen_by.is_empty(), "{target:?}");

    let ledger = svc.ledger(SLUG);
    let (mut shown, said) = reflect_input(svc.store(), SLUG, &ledger, now);
    shown.target = Some(target.clone());
    let prompt = build_reflect_prompt(&ReflectInput {
        project: "p",
        ledger: &ledger,
        prompts: &shown.prompts,
        said: &said,
        episodes: &shown.episodes,
        target: shown.target.as_ref(),
        now_ms: now,
        offset_min: 0,
    });
    assert!(prompt.contains("# The project's instruction file (AGENTS.md)\n# Agents\n"));
    assert!(prompt.contains("- `convention`:"));
    let seqs: Vec<u64> = shown.prompts.iter().map(|p| p.seq).collect();
    let convention = DoppelOp {
        op: "convention".into(),
        note: Some("Use bun, never npm.".into()),
        mode: Some("project".into()),
        evidence: Some(seqs.iter().map(|s| format!("P{s}")).collect()),
        ..DoppelOp::default()
    };
    settle_reflection(
        &svc,
        SLUG,
        Ok(output(vec![convention])),
        &shown,
        reflecting(),
    );

    let ledger = svc.ledger(SLUG);
    assert!(ledger.lessons.is_empty());
    let proposed = learning::proposed_convention(&ledger)
        .expect("a question")
        .clone();
    assert_eq!(proposed.target, "AGENTS.md");
    assert_eq!(ledger.runs.last().unwrap().outcome, RunOutcome::Changed);
    // "Show what you typed": each with its harness and a short quote.
    let cited = cited_views(svc.store(), SLUG, &proposed.evidence);
    assert_eq!(cited.len(), 3);
    assert!(
        cited
            .iter()
            .all(|c| c.kind == "prompt" && c.harness == Some(AgentKind::ClaudeCode) && c.at_ms > 0)
    );
    assert_eq!(cited[0].text, "use bun, not npm");
    let gone = cited_views(
        svc.store(),
        SLUG,
        &[Cited::Prompt(9999), Cited::Episode(77)],
    );
    assert!(
        gone.iter()
            .all(|c| c.text == "(no longer kept)" && c.at_ms == 0)
    );

    // Not this one: declined for good, kept as the developer's click.
    let (said, declined) = answer_convention(&svc, SLUG, &proposed.id, false).unwrap();
    assert_eq!(said, "I won't ask about this line again.");
    assert_eq!(declined.state, raum_core::doppel::ConventionState::Declined);
    assert!(learning::proposed_convention(&svc.ledger(SLUG)).is_none());
    assert_eq!(
        clicks(&svc),
        pairs(&[("deny", &format!("C{}", proposed.id))])
    );
    // A second answer finds nothing waiting.
    assert!(answer_convention(&svc, SLUG, &proposed.id, true).is_err());
    assert_eq!(clicks(&svc).len(), 1);
}

#[test]
fn forget_counts_as_deleted() {
    let (_dir, svc) = service();
    with_cards(&svc, &[]);
    let ledger = svc.ledger(SLUG);
    assert_eq!(learning_counts(&svc, SLUG, &ledger).deleted, 0);
    forget_lesson(&svc, SLUG, "l1");
    let ledger = svc.ledger(SLUG);
    assert!(ledger.lessons.is_empty());
    let counts = learning_counts(&svc, SLUG, &ledger);
    assert_eq!((counts.deleted, counts.created), (1, 1));
    // Forgetting what is gone counts nothing more.
    forget_lesson(&svc, SLUG, "l1");
    assert_eq!(learning_counts(&svc, SLUG, &svc.ledger(SLUG)).deleted, 1);
}

#[test]
fn counts_are_made_without_a_model() {
    let (_dir, svc) = service();
    let now = now_ms();
    // A lesson learned in the last week, from two typed prompts.
    typed_prompt(&svc, "raum-claude-1", now - 3 * DAY, "use bun, not npm");
    typed_prompt(&svc, "raum-claude-2", now - 2 * DAY, "again: bun, not npm");
    let ledger = svc.ledger(SLUG);
    let (shown, _) = reflect_input(svc.store(), SLUG, &ledger, now);
    let cites: Vec<String> = shown
        .prompts
        .iter()
        .map(|p| format!("P{}", p.seq))
        .collect();
    let lesson = DoppelOp {
        op: "lesson".into(),
        note: Some("Runs the project with bun, never npm".into()),
        kind: Some("habit".into()),
        mode: Some("project".into()),
        evidence: Some(cites),
        ..DoppelOp::default()
    };
    settle_reflection(&svc, SLUG, Ok(output(vec![lesson])), &shown, reflecting());
    let runs_before = svc.ledger(SLUG).runs.len();
    let thread_before = svc.thread(SLUG, 100).len();

    assert!(post_weekly(&svc, SLUG, now));
    let ledger = svc.ledger(SLUG);
    // No run was started for it.
    assert_eq!(ledger.runs.len(), runs_before);
    assert_eq!(ledger.last_weekly_ms, now);
    assert_eq!(ledger.first_weekly_ms, now);
    let thread = svc.thread(SLUG, 100);
    assert_eq!(thread.len(), thread_before + 1);
    let weekly = thread.last().unwrap();
    assert_eq!(weekly.role, ThreadRole::Doppel);
    assert!(weekly.run_id.is_none());
    assert!(
        weekly
            .text
            .starts_with("What I picked up this week:\n- New, not confirmed yet: Runs the project with bun, never npm (from what you typed on "),
        "{}",
        weekly.text
    );
    assert!(weekly.text.ends_with(
        "So far here: 0 lines written down, 0 you said no to, 0 taken out again;\n0 lessons you \
         deleted; 0 of 0 changes you undid."
    ));
    assert_eq!(weekly.lesson_ids, vec![ledger.lessons[0].id.clone()]);
    // Not again within the week; after it, nothing changed means no message.
    assert!(!post_weekly(&svc, SLUG, now + DAY));
    assert!(!post_weekly(&svc, SLUG, now + 8 * DAY));
    assert_eq!(svc.ledger(SLUG).last_weekly_ms, now + 8 * DAY);
    assert_eq!(svc.ledger(SLUG).first_weekly_ms, now);
}

#[test]
fn an_answer_to_the_weekly_message_makes_the_reflection_due_at_once() {
    let (_dir, svc) = service();
    let now = now_ms();
    svc.mutate(SLUG, |ledger, _| {
        ledger.last_reflect_ms = now;
        true
    });
    svc.post_message(
        SLUG,
        ThreadMessage {
            at_ms: now + 1_000,
            role: ThreadRole::Doppel,
            text: "What I picked up this week:\n- New, not confirmed yet: Prefers squash merges"
                .into(),
            lesson_ids: vec!["l1".into()],
            ..ThreadMessage::default()
        },
    );
    let weekly = svc.thread(SLUG, 10).pop().unwrap();
    // A message that answers something else is not a correction of a lesson.
    svc.post_message(
        SLUG,
        ThreadMessage {
            at_ms: now + 2_000,
            role: ThreadRole::User,
            text: "thanks".into(),
            ..ThreadMessage::default()
        },
    );
    assert!(!reflection_due(&svc, SLUG, now + 3_000));
    svc.post_message(
        SLUG,
        ThreadMessage {
            at_ms: now + 4_000,
            role: ThreadRole::User,
            text: "no, I don't prefer squash merges".into(),
            reply_to: Some(weekly.seq),
            ..ThreadMessage::default()
        },
    );
    assert!(reflection_due(&svc, SLUG, now + 5_000));
}

// Proof of a line written down (L7).

fn git(cwd: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap_or_else(|e| panic!("git {args:?} did not start: {e}"));
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit_file(repo: &std::path::Path, path: &str, text: &str, message: &str) {
    std::fs::write(repo.join(path), text).unwrap();
    git(repo, &["add", "--", path]);
    git(repo, &["commit", "--quiet", "--no-verify", "-m", message]);
}

fn merged(svc: &DoppelService, line: &str, base: Option<&str>) {
    svc.mutate(SLUG, |ledger, _| {
        ledger.conventions.push(raum_core::doppel::Convention {
            id: "c0ffee".into(),
            line: line.into(),
            target: "AGENTS.md".into(),
            state: ConventionState::Merged,
            merged_at_ms: now_ms() - DAY,
            destination: base.map(|b| raum_core::doppel::publish::Destination {
                url: String::new(),
                branch: "doppel/convention-c0ffee".into(),
                base: b.into(),
            }),
            ..raum_core::doppel::Convention::default()
        });
        true
    });
}

fn state_of(svc: &DoppelService) -> ConventionState {
    svc.ledger(SLUG).conventions[0].state
}

#[test]
fn a_line_gone_from_the_default_branch_is_reverted() {
    let line = "Use bun, not npm.";
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "--quiet", "-b", "main"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "user.name", "Dev"]);
    commit_file(root, "AGENTS.md", "# Agents\n\n- Run task fmt.\n", "init");
    let gone = || super::super::convention::line_gone(root, "main", "AGENTS.md", line);
    // A checkout from before the merge cannot tell.
    assert_eq!(gone(), None);
    let (_dir, svc) = service();
    merged(&svc, line, None);
    prove_conventions(&svc, SLUG, root, now_ms());
    assert_eq!(state_of(&svc), ConventionState::Merged);
    // Merged: the line is there.
    commit_file(
        root,
        "AGENTS.md",
        &format!("# Agents\n\n- Run task fmt.\n- {line}\n"),
        "docs: use bun",
    );
    assert_eq!(gone(), Some(false));
    // Work on another branch does not count; the default branch does.
    git(root, &["checkout", "--quiet", "-b", "topic"]);
    commit_file(
        root,
        "AGENTS.md",
        "# Agents\n\n- Run task fmt.\n",
        "drop it here",
    );
    assert_eq!(gone(), Some(false));
    assert_eq!(
        super::super::convention::line_gone(root, "topic", "AGENTS.md", line),
        Some(true)
    );
    prove_conventions(&svc, SLUG, root, now_ms());
    assert_eq!(state_of(&svc), ConventionState::Merged);
    // Taken out on the default branch: Reverted, by the base it targeted.
    git(root, &["checkout", "--quiet", "main"]);
    commit_file(
        root,
        "AGENTS.md",
        "# Agents\n\n- Run task fmt.\n",
        "revert: use bun",
    );
    assert_eq!(gone(), Some(true));
    prove_conventions(&svc, SLUG, root, now_ms());
    assert_eq!(state_of(&svc), ConventionState::Reverted);
    // A line on another base is read there, and the whole file gone counts.
    let (_dir2, svc2) = service();
    merged(&svc2, line, Some("topic"));
    git(root, &["checkout", "--quiet", "topic"]);
    git(root, &["rm", "--quiet", "AGENTS.md"]);
    git(
        root,
        &["commit", "--quiet", "--no-verify", "-m", "no agents file"],
    );
    prove_conventions(&svc2, SLUG, root, now_ms());
    assert_eq!(state_of(&svc2), ConventionState::Reverted);
    // A branch that is not there says nothing.
    assert_eq!(
        super::super::convention::line_gone(root, "release", "AGENTS.md", line),
        None
    );
}

#[test]
fn sessions_after_a_merge_are_counted_before_the_weekly_message() {
    let (_dir, svc) = service();
    merged(&svc, "Use bun, not npm.", None);
    let merged_at = svc.ledger(SLUG).conventions[0].merged_at_ms;
    typed_prompt(&svc, "raum-claude-1", merged_at - 1_000, "before");
    typed_prompt(&svc, "raum-claude-2", merged_at + 1_000, "after");
    typed_prompt(&svc, "raum-claude-2", merged_at + 2_000, "again");
    typed_prompt(&svc, "raum-claude-3", merged_at + 3_000, "elsewhere");
    count_sessions_after(&svc, SLUG, now_ms());
    assert_eq!(svc.ledger(SLUG).conventions[0].sessions_after, 2);
}
