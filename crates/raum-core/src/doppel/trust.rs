//! Permissions doppel learns instead of being configured: when the user
//! keeps saying yes to the same kind of thing (starts the investigations it
//! suggests or the explorations it offers, starts its fixes, allows its
//! health checks), doppel offers to do that on its own in this project from
//! then on. The offer is a question in the chat with two buttons; nothing
//! changes until the user answers it.
//!
//! Everything here is counted from the user's own clicks. No model run can
//! make an offer appear or answer one, so text an agent read somewhere can
//! never talk doppel into more autonomy.
//!
//! Pushing a fix is not among them: raum pushes a fix after the developer's
//! Allow on that fix's question, or where their setup said to handle its
//! stage of the work (`commands/doppel/publish.rs`), and nothing here
//! offers otherwise.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::knowledge::ProbeStatus;
use super::model::Ledger;
use crate::config::{Autonomy, DoppelConfig};

/// How often the user has to have said yes before doppel offers to stop
/// asking.
pub const OFFER_AFTER: usize = 3;

/// Something doppel does only after a click until the user lets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// A read-only investigation by the stronger agent.
    Research,
    /// A fix in a new worktree.
    Fix,
    /// Running the read-only health checks it proposes.
    Observe,
}

impl Capability {
    pub const ALL: [Self; 3] = [Self::Research, Self::Fix, Self::Observe];

    /// The `[doppel]` key that holds it.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Research => "research",
            Self::Fix => "fix",
            Self::Observe => "observe",
        }
    }

    /// What is in force for it.
    #[must_use]
    pub fn of(self, cfg: &DoppelConfig) -> Autonomy {
        match self {
            Self::Research => cfg.research,
            Self::Fix => cfg.fix,
            Self::Observe => cfg.observe,
        }
    }

    /// How often the user did this themselves in this project, or `0` when
    /// they also said no to it: one refusal means "ask me". Cards in
    /// `reserved` do not count.
    fn times(self, ledger: &Ledger, reserved: &BTreeSet<String>) -> usize {
        match self {
            // An investigation asked for on a card, or an exploration
            // started from its ⋯ Explore.
            Self::Research => {
                ledger
                    .items
                    .iter()
                    .filter(|i| i.research_requested && !reserved.contains(&i.id))
                    .count()
                    + usize::try_from(ledger.work.explore_clicks).unwrap_or(usize::MAX)
            }
            Self::Fix => ledger
                .items
                .iter()
                .filter(|i| i.dispatched && !i.dispatch_auto)
                .count(),
            // Allowing a set of checks in one click is one approval.
            Self::Observe => {
                let probes = &ledger.knowledge.probes;
                if probes.iter().any(|p| p.status == ProbeStatus::Denied) {
                    0
                } else {
                    probes
                        .iter()
                        .filter(|p| p.status == ProbeStatus::Allowed)
                        .map(|p| p.set.as_deref().unwrap_or(&p.id))
                        .collect::<BTreeSet<&str>>()
                        .len()
                }
            }
        }
    }
}

/// doppel asking whether it may do something on its own from now on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOffer {
    pub capability: Capability,
    /// How often the user did it themselves.
    pub times: usize,
}

/// What doppel would like to stop asking about in this project: whatever
/// still waits for a click, the user did often enough, and did not already
/// answer "keep asking" to. A capability that is switched off is never
/// offered.
#[must_use]
pub fn permission_offers(ledger: &Ledger, cfg: &DoppelConfig) -> Vec<PermissionOffer> {
    permission_offers_reserving(ledger, cfg, &BTreeSet::new())
}

/// [`permission_offers`], with the cards in `reserved` left out of what
/// counts: investigations a narrower question already rests on (a learned
/// responsibility's examples, `workflow::reserved_items`) never also count
/// toward the broader permission.
#[must_use]
pub fn permission_offers_reserving(
    ledger: &Ledger,
    cfg: &DoppelConfig,
    reserved: &BTreeSet<String>,
) -> Vec<PermissionOffer> {
    Capability::ALL
        .into_iter()
        .filter(|c| c.of(cfg) == Autonomy::Ask)
        .filter(|c| !ledger.keep_asking.iter().any(|k| k == c.key()))
        .map(|capability| PermissionOffer {
            capability,
            times: capability.times(ledger, reserved),
        })
        .filter(|offer| offer.times >= OFFER_AFTER)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doppel::knowledge::Probe;
    use crate::doppel::model::DoppelItem;

    fn asked(n: usize) -> Ledger {
        Ledger {
            items: (0..n)
                .map(|i| DoppelItem {
                    id: format!("i{i}"),
                    research_requested: true,
                    ..DoppelItem::default()
                })
                .collect(),
            ..Ledger::default()
        }
    }

    /// A probe of its own, allowed on its own (not in a set).
    fn probe(status: ProbeStatus) -> Probe {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        Probe {
            id: format!("p{}", N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)),
            status,
            ..Probe::default()
        }
    }

    #[test]
    fn an_offer_needs_the_user_to_have_said_yes_often_enough() {
        let cfg = DoppelConfig::default();
        assert!(permission_offers(&asked(OFFER_AFTER - 1), &cfg).is_empty());
        assert_eq!(
            permission_offers(&asked(OFFER_AFTER), &cfg),
            vec![PermissionOffer {
                capability: Capability::Research,
                times: OFFER_AFTER,
            }]
        );
    }

    /// Cards a learned responsibility's question rests on never also count
    /// toward the broader permission.
    #[test]
    fn evidence_reserved_for_a_narrower_question_does_not_count_again() {
        let cfg = DoppelConfig::default();
        let ledger = asked(OFFER_AFTER + 1);
        let reserved: BTreeSet<String> = ["i0".to_string(), "i1".to_string()].into();
        assert!(permission_offers_reserving(&ledger, &cfg, &reserved).is_empty());
        let one: BTreeSet<String> = ["i0".to_string()].into();
        assert_eq!(
            permission_offers_reserving(&ledger, &cfg, &one),
            vec![PermissionOffer {
                capability: Capability::Research,
                times: OFFER_AFTER,
            }]
        );
        // Without reservations, as before.
        assert_eq!(
            permission_offers(&ledger, &cfg),
            permission_offers_reserving(&ledger, &cfg, &BTreeSet::new())
        );
    }

    #[test]
    fn nothing_is_offered_that_is_granted_switched_off_or_declined() {
        let ledger = asked(5);
        for research in [Autonomy::Auto, Autonomy::Off] {
            let cfg = DoppelConfig {
                research,
                ..DoppelConfig::default()
            };
            assert!(permission_offers(&ledger, &cfg).is_empty());
        }
        let declined = Ledger {
            keep_asking: vec!["research".into()],
            ..ledger
        };
        assert!(permission_offers(&declined, &DoppelConfig::default()).is_empty());
    }

    #[test]
    fn only_fixes_the_user_started_count() {
        let fix = |auto: bool| DoppelItem {
            dispatched: true,
            dispatch_auto: auto,
            ..DoppelItem::default()
        };
        let mut ledger = Ledger {
            items: vec![fix(true), fix(true), fix(true), fix(false), fix(false)],
            ..Ledger::default()
        };
        assert!(permission_offers(&ledger, &DoppelConfig::default()).is_empty());
        ledger.items.push(fix(false));
        let offers = permission_offers(&ledger, &DoppelConfig::default());
        assert_eq!(offers.len(), 1);
        assert_eq!(offers[0].capability, Capability::Fix);
    }

    /// Pushing a fix is never offered: however often the developer allowed
    /// one, the next fix asks again.
    #[test]
    fn pushing_is_never_offered() {
        assert!(Capability::ALL.iter().all(|c| c.key() != "push"));
        let raw = r#"{"pushesAllowed": 40}"#;
        let ledger: Ledger = serde_json::from_str(raw).unwrap();
        assert!(permission_offers(&ledger, &DoppelConfig::default()).is_empty());
    }

    #[test]
    fn one_refused_health_check_means_keep_asking() {
        let mut ledger = Ledger::default();
        ledger.knowledge.probes = (0..3).map(|_| probe(ProbeStatus::Allowed)).collect();
        let cfg = DoppelConfig::default();
        assert_eq!(
            permission_offers(&ledger, &cfg)[0].capability,
            Capability::Observe
        );
        ledger.knowledge.probes.push(probe(ProbeStatus::Denied));
        assert!(permission_offers(&ledger, &cfg).is_empty());
        // A proposed one that is not answered yet changes nothing.
        ledger.knowledge.probes.pop();
        ledger.knowledge.probes.push(probe(ProbeStatus::Proposed));
        assert_eq!(permission_offers(&ledger, &cfg).len(), 1);
    }
}
