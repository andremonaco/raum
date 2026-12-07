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
    assert!(
        weekly
            .text
            .ends_with("So far here: 0 lessons you deleted; 0 of 0 changes you undid.")
    );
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
