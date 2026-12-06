//! A held push (plan 70, package A4): a commit a review passed that changes
//! something the developer decides on (CI, publishing, what agents read,
//! git hooks, doppel's settings, something secret-shaped, or work based on
//! outside text). It waits for their click and never spends: only
//! `doppel_publish_answer` settles it, Allow pushing exactly the commit and
//! destination recorded here. The engine only drops it when its card is
//! closed or gone.

use super::engine::Seen;
use super::{Actor, Anchor, Duty, DutyKind, DutyState, Evidence, EvidenceSource, NewDuty};
use super::{Revision, Step};
use crate::doppel::Ledger;
use crate::doppel::origin::Origin;
use crate::doppel::publish::{Destination, short_sha};
use crate::doppel::secrets::redact_text;

/// The step a held push waits in.
pub const STEP_HELD: &str = "held";
/// Why a held push was dropped on its own.
pub const CARD_CLOSED: &str = "The card was closed.";
pub const REPLACED: &str = "A newer commit replaced this one.";
/// Why a held push of a line for the instruction file was dropped on its own.
pub const LINE_CLOSED: &str = "The line is no longer waiting to be added.";
/// Longest evidence line (the changed paths).
const MAX_PATHS_TEXT: usize = 200;

/// `publish:<item id>@<sha>`, or `publish:C<convention id>@<sha>`. With the
/// sha in it, a new held commit for the same card is a new row and a replay
/// of the same commit is not.
#[must_use]
pub fn subject(target: &str, sha: &str) -> String {
    format!("publish:{target}@{sha}")
}

/// The target a publish subject names (`<item id>` or `C<convention id>`).
#[must_use]
pub fn target(subject: &str) -> Option<&str> {
    let rest = subject.strip_prefix("publish:")?;
    rest.split_once('@').map(|(target, _)| target)
}

/// The `NewDuty` for a held push: waiting on the developer, never spending
/// (`cost_cap_micros` and `run_cap` 0), observed by code, with the changed
/// paths as its evidence, the worktree and commit as its anchor and the
/// destination in `detail`, so the answer is bound to them.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn new_hold(
    target: &str,
    item_id: Option<&str>,
    title: &str,
    dest: &Destination,
    worktree: &str,
    sha: &str,
    paths: &[String],
    now_ms: u64,
) -> NewDuty {
    let mut text = redact_text(&paths.join(", "));
    if text.chars().count() > MAX_PATHS_TEXT {
        text = text.chars().take(MAX_PATHS_TEXT - 1).collect::<String>() + "…";
    }
    NewDuty {
        kind: DutyKind::Publish,
        subject: subject(target, sha),
        title: format!("Push {} for \"{}\"", short_sha(sha), title.trim()),
        state: DutyState::Waiting,
        next_actor: Actor::Developer,
        step: STEP_HELD.to_string(),
        anchor: Anchor {
            worktree: Some(worktree.to_string()),
            revision: Some(Revision {
                branch: dest.branch.clone(),
                head: sha.to_string(),
                dirty: false,
            }),
            ..Anchor::default()
        },
        evidence: vec![Evidence {
            source: EvidenceSource::Code,
            revision: Some(sha.to_string()),
            at_ms: now_ms,
            text,
            ..Evidence::default()
        }],
        item_id: item_id.map(str::to_string),
        origin: Origin::ObservedByCode,
        cost_cap_micros: 0,
        run_cap: 0,
        detail: serde_json::json!({ "destination": dest }),
        observed_at_ms: now_ms,
        ..NewDuty::default()
    }
}

/// The commit a held push would push.
#[must_use]
pub fn sha(duty: &Duty) -> Option<&str> {
    duty.anchor
        .revision
        .as_ref()
        .map(|r| r.head.as_str())
        .filter(|s| !s.is_empty())
}

/// Where a held push would push it.
#[must_use]
pub fn destination(duty: &Duty) -> Option<Destination> {
    serde_json::from_value(duty.detail.get("destination")?.clone()).ok()
}

/// The result an Allow that pushed leaves.
#[must_use]
pub fn pushed(sha: &str, pr: u64) -> String {
    format!("Pushed {}; pull request #{pr}.", short_sha(sha))
}

/// The result of "Not this one".
#[must_use]
pub fn declined(sha: &str) -> String {
    format!("Not pushed: you said no to commit {}.", short_sha(sha))
}

/// The duty dropped with `why`.
#[must_use]
pub fn dropped(duty: &Duty, why: &str) -> Duty {
    let mut duty = duty.clone();
    duty.state = DutyState::Dropped;
    duty.result = Some(why.to_string());
    duty
}

/// Engine step. Never settles the push: only the developer's click does.
/// Drops the row when its card is closed or gone ("The card was closed."),
/// or for a line when it no longer waits to be added; otherwise
/// [`Step::Stay`].
#[must_use]
pub fn step(duty: &Duty, ledger: &Ledger, _seen: &Seen) -> Step {
    use crate::doppel::ConventionState;
    if let Some(id) = target(&duty.subject).and_then(|t| t.strip_prefix('C')) {
        let waits = ledger.conventions.iter().any(|c| {
            c.id == id && matches!(c.state, ConventionState::Accepted | ConventionState::Opened)
        });
        return if waits {
            Step::Stay
        } else {
            Step::To(Box::new(dropped(duty, LINE_CLOSED)))
        };
    }
    let Some(id) = duty.item_id.as_deref() else {
        return Step::Stay;
    };
    match ledger.items.iter().find(|i| i.id == id) {
        Some(item) if item.status.is_live() => Step::Stay,
        _ => Step::To(Box::new(dropped(duty, CARD_CLOSED))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doppel::{DoppelItem, ItemStatus};

    fn dest() -> Destination {
        Destination {
            url: "https://github.com/o/r.git".into(),
            branch: "doppel/x-aa0001".into(),
            base: "main".into(),
        }
    }

    fn hold() -> NewDuty {
        new_hold(
            "aa0001",
            Some("aa0001"),
            "Fix it",
            &dest(),
            "/wt",
            "0123456789abcdef",
            &[".github/workflows/ci.yml".to_string()],
            5,
        )
    }

    #[test]
    fn a_publish_duty_costs_nothing_and_waits_on_the_developer() {
        let new = hold();
        assert_eq!(new.kind, DutyKind::Publish);
        assert_eq!(new.cost_cap_micros, 0);
        assert_eq!(new.run_cap, 0);
        assert_eq!(new.state, DutyState::Waiting);
        assert_eq!(new.next_actor, Actor::Developer);
        assert_eq!(new.origin, Origin::ObservedByCode);
        assert_eq!(new.subject, "publish:aa0001@0123456789abcdef");
        assert_eq!(target(&new.subject), Some("aa0001"));
        let duty = new.into_duty("d1".into(), 5, None);
        assert_eq!(sha(&duty), Some("0123456789abcdef"));
        assert_eq!(destination(&duty), Some(dest()));
        assert_eq!(
            duty.evidence[0].revision.as_deref(),
            Some("0123456789abcdef")
        );
        assert_eq!(duty.evidence[0].text, ".github/workflows/ci.yml");
        // It offers nothing in a menu: only its own answer settles it.
        assert!(duty.actions().is_empty());
        assert_eq!(duty.settle_refusal(), super::super::PUBLISH_REFUSAL);
    }

    #[test]
    fn the_publish_step_never_settles_and_drops_on_a_closed_card() {
        let duty = hold().into_duty("d1".into(), 5, None);
        let seen = Seen::default();
        let mut ledger = Ledger::default();
        // Gone.
        let Step::To(after) = step(&duty, &ledger, &seen) else {
            panic!("a held push of a card that is gone is dropped");
        };
        assert_eq!(after.state, DutyState::Dropped);
        assert_eq!(after.result.as_deref(), Some(CARD_CLOSED));
        for (status, stays) in [
            (ItemStatus::Open, true),
            (ItemStatus::Claimed, true),
            (ItemStatus::Landed, true),
            (ItemStatus::Snoozed, true),
            (ItemStatus::Done, false),
            (ItemStatus::Dismissed, false),
            (ItemStatus::Retired, false),
            (ItemStatus::Ignored, false),
        ] {
            ledger.items = vec![DoppelItem {
                id: "aa0001".into(),
                status,
                ..DoppelItem::default()
            }];
            match step(&duty, &ledger, &seen) {
                Step::Stay => assert!(stays, "{status:?}"),
                Step::To(after) => {
                    assert!(!stays, "{status:?}");
                    assert_eq!(after.state, DutyState::Dropped);
                }
                Step::Blind(_) => panic!("never blind"),
            }
        }
    }
}
