//! Episodes captured where they happen (plan 70, L1).

use raum_core::agent::{AgentKind, SessionId};
use raum_core::agent_state::PromptUpdated;
use raum_core::config::{DoppelConfig, TrackedSession};
use raum_core::doppel::ledger::claim_marker;
use raum_core::doppel::{
    DismissReason, DoppelItem, EpisodeKind, ItemKind, ItemStatus, Lesson, PromptAuthor,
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
