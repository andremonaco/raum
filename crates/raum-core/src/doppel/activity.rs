//! What doppel is doing right now, per project: the heartbeat polling its
//! watches, a look, a study, an investigation, a fix being started. Several
//! can run at once in one project (a scout beside an investigation).
//!
//! In memory only — after a restart nothing is in flight. The service wraps
//! each entry in a guard that ends it however the work ends; this board only
//! keeps the list.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::doppel::model::{ActivityKind, DoppelActivity};

/// Names one begun activity, to update or end it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityToken {
    slug: String,
    id: u64,
}

impl ActivityToken {
    /// The project the activity belongs to.
    pub fn slug(&self) -> &str {
        &self.slug
    }
}

type Entries = HashMap<String, Vec<(u64, DoppelActivity)>>;

/// Every project's in-flight activities, oldest first.
#[derive(Debug, Default)]
pub struct ActivityBoard {
    next: AtomicU64,
    by_project: Mutex<Entries>,
}

impl ActivityBoard {
    pub fn new() -> Self {
        Self::default()
    }

    /// The board, even after a panic while it was locked: every change to it
    /// is one push, retain or assignment, so it is never left half-written —
    /// and a board that refused to lock would never end anything on it.
    fn entries(&self) -> MutexGuard<'_, Entries> {
        self.by_project
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Put an activity on the board for `slug`.
    pub fn begin(
        &self,
        slug: &str,
        kind: ActivityKind,
        item_id: Option<&str>,
        detail: Option<&str>,
        auto: bool,
        now_ms: u64,
    ) -> ActivityToken {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let activity = DoppelActivity {
            kind,
            item_id: item_id.map(str::to_string),
            detail: detail.map(str::to_string),
            auto,
            started_at_ms: now_ms,
        };
        self.entries()
            .entry(slug.to_string())
            .or_default()
            .push((id, activity));
        ActivityToken {
            slug: slug.to_string(),
            id,
        }
    }

    /// Replace the progress line of a running activity. Returns whether it
    /// changed (an ended activity does not).
    pub fn set_detail(&self, token: &ActivityToken, detail: Option<String>) -> bool {
        let mut entries = self.entries();
        let Some((_, activity)) = entries
            .get_mut(&token.slug)
            .and_then(|list| list.iter_mut().find(|(id, _)| *id == token.id))
        else {
            return false;
        };
        if activity.detail == detail {
            return false;
        }
        activity.detail = detail;
        true
    }

    /// Take an activity off the board. Returns whether it was still on it:
    /// ending one twice is harmless.
    pub fn end(&self, token: &ActivityToken) -> bool {
        let mut entries = self.entries();
        let Some(list) = entries.get_mut(&token.slug) else {
            return false;
        };
        let before = list.len();
        list.retain(|(id, _)| *id != token.id);
        let ended = list.len() < before;
        if list.is_empty() {
            entries.remove(&token.slug);
        }
        ended
    }

    /// What `slug` is doing, oldest first.
    pub fn of(&self, slug: &str) -> Vec<DoppelActivity> {
        self.entries()
            .get(slug)
            .map(|list| list.iter().map(|(_, a)| a.clone()).collect())
            .unwrap_or_default()
    }

    /// Everything on the board, by project (sorted), each project's oldest
    /// first: what a quit cuts off.
    pub fn all(&self) -> Vec<(String, DoppelActivity)> {
        let entries = self.entries();
        let mut slugs: Vec<&String> = entries.keys().collect();
        slugs.sort();
        slugs
            .into_iter()
            .flat_map(|slug| {
                entries[slug]
                    .iter()
                    .map(move |(_, a)| (slug.clone(), a.clone()))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(board: &ActivityBoard, slug: &str) -> Vec<ActivityKind> {
        board.of(slug).into_iter().map(|a| a.kind).collect()
    }

    #[test]
    fn an_activity_is_on_the_board_until_it_ends() {
        let board = ActivityBoard::new();
        assert!(board.of("p").is_empty());
        let token = board.begin("p", ActivityKind::Looking, None, None, true, 10);
        assert_eq!(token.slug(), "p");
        assert_eq!(
            board.of("p"),
            vec![DoppelActivity {
                kind: ActivityKind::Looking,
                item_id: None,
                detail: None,
                auto: true,
                started_at_ms: 10,
            }]
        );
        assert!(board.end(&token));
        assert!(board.of("p").is_empty());
        // Ending it again changes nothing and says so.
        assert!(!board.end(&token));
        assert!(board.of("p").is_empty());
    }

    #[test]
    fn overlapping_activities_are_listed_oldest_first_and_end_independently() {
        let board = ActivityBoard::new();
        let watching = board.begin("p", ActivityKind::Watching, None, None, true, 1);
        let research = board.begin(
            "p",
            ActivityKind::Researching,
            Some("ab12cd"),
            None,
            false,
            2,
        );
        let fix = board.begin(
            "p",
            ActivityKind::StartingFix,
            Some("ab12cd"),
            None,
            true,
            2,
        );
        assert_eq!(
            kinds(&board, "p"),
            [
                ActivityKind::Watching,
                ActivityKind::Researching,
                ActivityKind::StartingFix
            ]
        );
        assert!(board.end(&research));
        assert_eq!(
            kinds(&board, "p"),
            [ActivityKind::Watching, ActivityKind::StartingFix]
        );
        let shown = board.of("p");
        assert_eq!(shown[1].item_id.as_deref(), Some("ab12cd"));
        assert!(board.end(&watching) && board.end(&fix));
        assert!(board.of("p").is_empty());
    }

    #[test]
    fn the_progress_line_follows_the_work() {
        let board = ActivityBoard::new();
        let token = board.begin("p", ActivityKind::Scouting, None, Some("tokio"), true, 1);
        assert_eq!(board.of("p")[0].detail.as_deref(), Some("tokio"));
        assert!(board.set_detail(&token, Some("serde".into())));
        assert_eq!(board.of("p")[0].detail.as_deref(), Some("serde"));
        // The same line again is no change.
        assert!(!board.set_detail(&token, Some("serde".into())));
        assert!(board.set_detail(&token, None));
        assert_eq!(board.of("p")[0].detail, None);
        // An ended activity cannot be brought back by an update.
        board.end(&token);
        assert!(!board.set_detail(&token, Some("late".into())));
        assert!(board.of("p").is_empty());
    }

    #[test]
    fn projects_do_not_see_each_others_activities() {
        let board = ActivityBoard::new();
        let a = board.begin("a", ActivityKind::Studying, None, None, true, 1);
        let b = board.begin("b", ActivityKind::Answering, None, None, false, 1);
        assert_eq!(kinds(&board, "a"), [ActivityKind::Studying]);
        assert_eq!(kinds(&board, "b"), [ActivityKind::Answering]);
        // A token only ever ends its own entry.
        let stray = ActivityToken {
            slug: "b".into(),
            id: a.id,
        };
        assert!(!board.end(&stray));
        assert_eq!(kinds(&board, "a"), [ActivityKind::Studying]);
        assert!(board.end(&a));
        assert_eq!(kinds(&board, "b"), [ActivityKind::Answering]);
        assert!(board.of("c").is_empty());
        assert!(board.end(&b));
    }

    #[test]
    fn all_lists_every_project_in_order() {
        let board = ActivityBoard::new();
        board.begin("b", ActivityKind::Looking, None, None, true, 3);
        board.begin("a", ActivityKind::Researching, Some("x"), None, false, 1);
        board.begin("a", ActivityKind::Scouting, None, None, true, 2);
        let all: Vec<(String, ActivityKind)> =
            board.all().into_iter().map(|(s, a)| (s, a.kind)).collect();
        assert_eq!(
            all,
            [
                ("a".to_string(), ActivityKind::Researching),
                ("a".to_string(), ActivityKind::Scouting),
                ("b".to_string(), ActivityKind::Looking),
            ]
        );
    }

    #[test]
    fn a_panic_while_the_board_was_locked_does_not_stall_it() {
        let board = ActivityBoard::new();
        let token = board.begin("p", ActivityKind::Looking, None, None, true, 1);
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = board.by_project.lock().unwrap();
            panic!("poison the board");
        }));
        assert!(poisoned.is_err() && board.by_project.is_poisoned());
        assert_eq!(kinds(&board, "p"), [ActivityKind::Looking]);
        assert!(board.end(&token));
        assert!(board.of("p").is_empty());
    }
}
