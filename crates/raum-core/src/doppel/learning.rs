//! What doppel learns from the developer (plan 70, gap 9).
//!
//! Three things count as the developer acting themselves: what they typed to
//! their coding agents (journal prompts whose author is `typed`, read with
//! `DoppelStore::typed_prompts_since`), what they wrote to doppel (the
//! thread), and what they clicked on what doppel showed them. Clicks, and
//! what doppel or an agent did on its own, are [`Episode`]s in the
//! `episodes` table, kept by age ([`EPISODE_KEEP_MS`]). A typed prompt is
//! never copied into an episode: it stays in the journal, so muting the
//! `sessions` watch also stops doppel learning from prompts.

use super::duty::Actor;
use super::model::{DoppelItem, Episode, EpisodeKind, Ledger};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// How long an episode is kept: the same window as typed prompts.
pub const EPISODE_KEEP_MS: u64 = 120 * DAY_MS;

/// At most this many episodes per project; the oldest go first.
pub const EPISODE_BACKSTOP: usize = 10_000;

/// An episode's text is clipped to this many characters.
pub const EPISODE_TEXT_MAX: usize = 1000;

/// What the developer clicked on a card, recorded against it.
#[must_use]
pub fn click_on_card(ledger: &Ledger, id: &str, verdict: &str, at_ms: u64) -> Episode {
    Episode {
        at_ms,
        kind: EpisodeKind::Click,
        actor: Actor::Developer,
        verdict: Some(verdict.to_string()),
        ..about_card(ledger, id)
    }
}

/// What the developer clicked on something that is not a card: a question
/// doppel asked, a check, a lesson.
#[must_use]
pub fn click(subject: &str, text: &str, verdict: &str, at_ms: u64) -> Episode {
    Episode {
        at_ms,
        kind: EpisodeKind::Click,
        actor: Actor::Developer,
        subject: Some(subject.to_string()),
        text: text.to_string(),
        verdict: Some(verdict.to_string()),
        ..Episode::default()
    }
}

/// What doppel, or an agent session, did on its own about a card.
#[must_use]
pub fn act_on_card(
    ledger: &Ledger,
    id: &str,
    actor: Actor,
    verdict: &str,
    session: Option<&str>,
    at_ms: u64,
) -> Episode {
    Episode {
        at_ms,
        kind: EpisodeKind::Act,
        actor,
        session: session.map(str::to_string),
        verdict: Some(verdict.to_string()),
        ..about_card(ledger, id)
    }
}

/// What doppel did on its own about something that is not a card.
#[must_use]
pub fn act(subject: &str, text: &str, verdict: &str, at_ms: u64) -> Episode {
    Episode {
        at_ms,
        kind: EpisodeKind::Act,
        actor: Actor::Doppel,
        subject: Some(subject.to_string()),
        text: text.to_string(),
        verdict: Some(verdict.to_string()),
        ..Episode::default()
    }
}

/// The card's id, category and title; only the id when it is gone.
fn about_card(ledger: &Ledger, id: &str) -> Episode {
    let item: Option<&DoppelItem> = ledger.items.iter().find(|i| i.id == id);
    Episode {
        subject: Some(id.to_string()),
        category: item.map(|i| i.category().to_string()),
        text: item.map(|i| i.title.clone()).unwrap_or_default(),
        ..Episode::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doppel::ItemKind;

    #[test]
    fn a_click_on_a_card_carries_its_title_and_category() {
        let mut ledger = Ledger::default();
        ledger.items.push(DoppelItem {
            id: "c1".into(),
            title: "CI is red on main".into(),
            watch: Some("ci".into()),
            kind: ItemKind::Gap,
            ..DoppelItem::default()
        });
        let e = click_on_card(&ledger, "c1", "dismiss", 7);
        assert_eq!(e.kind, EpisodeKind::Click);
        assert_eq!(e.actor, Actor::Developer);
        assert_eq!(e.subject.as_deref(), Some("c1"));
        assert_eq!(e.category.as_deref(), Some("ci"));
        assert_eq!(e.text, "CI is red on main");
        assert_eq!(e.verdict.as_deref(), Some("dismiss"));
        // A card that is gone is still recorded by its id.
        let gone = act_on_card(&ledger, "zz", Actor::Agent, "claim", Some("s1"), 8);
        assert_eq!(gone.kind, EpisodeKind::Act);
        assert_eq!(gone.subject.as_deref(), Some("zz"));
        assert_eq!(gone.session.as_deref(), Some("s1"));
        assert!(gone.text.is_empty() && gone.category.is_none());
    }

    #[test]
    fn cited_ids_read_and_write_as_the_prompt_shows_them() {
        use crate::doppel::Cited;
        for (text, cited) in [
            ("P12", Cited::Prompt(12)),
            ("S3", Cited::Said(3)),
            ("E40", Cited::Episode(40)),
        ] {
            assert_eq!(text.parse::<Cited>().unwrap(), cited);
            assert_eq!(cited.to_string(), text);
            let json = serde_json::to_string(&cited).unwrap();
            assert_eq!(json, format!("\"{text}\""));
            assert_eq!(serde_json::from_str::<Cited>(&json).unwrap(), cited);
        }
        assert_eq!(" e7 ".parse::<Cited>().unwrap(), Cited::Episode(7));
        for bad in ["", "P", "X1", "P-1", "P1a", "L3", "C1f2e3a", "E 4"] {
            assert!(bad.parse::<Cited>().is_err(), "{bad}");
        }
        assert!(serde_json::from_str::<Cited>("\"Q1\"").is_err());
    }
}
