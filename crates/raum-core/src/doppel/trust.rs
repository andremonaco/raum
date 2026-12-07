//! Permissions doppel learns instead of being configured: when the user
//! keeps saying yes to the same kind of thing (starts the investigations it
//! suggests or the explorations it offers, starts its fixes, allows the
//! push of its fixes, allows its health checks), doppel offers to do that
//! on its own in this project from then on. The offer is a question in the chat with two buttons; nothing
//! changes until the user answers it.
//!
//! Everything here is counted from the user's own clicks. No model run can
//! make an offer appear or answer one, so text an agent read somewhere can
//! never talk doppel into more autonomy.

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
    /// Pushing a fix's reviewed commit and opening its pull request. A fix
    /// whose brief came from outside text asks whatever this says.
    Push,
    /// Running the read-only health checks it proposes.
    Observe,
}

impl Capability {
    pub const ALL: [Self; 4] = [Self::Research, Self::Fix, Self::Push, Self::Observe];

    /// The `[doppel]` key that holds it.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Research => "research",
            Self::Fix => "fix",
            Self::Push => "push",
            Self::Observe => "observe",
        }
    }

    /// What is in force for it.
    #[must_use]
    pub fn of(self, cfg: &DoppelConfig) -> Autonomy {
        match self {
            Self::Research => cfg.research,
            Self::Fix => cfg.fix,
            Self::Push => cfg.push,
            Self::Observe => cfg.observe,
        }
    }

    /// How often the user did this themselves in this project, or `0` when
    /// they also said no to it: one refusal means "ask me".
    fn times(self, ledger: &Ledger) -> usize {
        match self {
            // An investigation asked for on a card, or an exploration
            // started from its ⋯ Explore.
            Self::Research => {
                ledger.items.iter().filter(|i| i.research_requested).count()
                    + usize::try_from(ledger.work.explore_clicks).unwrap_or(usize::MAX)
            }
            Self::Fix => ledger
                .items
                .iter()
                .filter(|i| i.dispatched && !i.dispatch_auto)
                .count(),
            // Each Allow on a push question; one "Not this one" means "ask
            // me", as a refused health check does.
            Self::Push if ledger.pushes_declined > 0 => 0,
            Self::Push => usize::try_from(ledger.pushes_allowed).unwrap_or(usize::MAX),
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
                        .collect::<std::collections::BTreeSet<&str>>()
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
    Capability::ALL
        .into_iter()
        .filter(|c| c.of(cfg) == Autonomy::Ask)
        .filter(|c| !ledger.keep_asking.iter().any(|k| k == c.key()))
        .map(|capability| PermissionOffer {
            capability,
            times: capability.times(ledger),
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

    #[test]
    fn allowed_pushes_count_and_one_refusal_means_keep_asking() {
        let cfg = DoppelConfig::default();
        let mut ledger = Ledger {
            pushes_allowed: u32::try_from(OFFER_AFTER - 1).unwrap(),
            ..Ledger::default()
        };
        assert!(permission_offers(&ledger, &cfg).is_empty());
        ledger.pushes_allowed += 1;
        assert_eq!(
            permission_offers(&ledger, &cfg),
            vec![PermissionOffer {
                capability: Capability::Push,
                times: OFFER_AFTER,
            }]
        );
        // Starting fixes is a different permission: pushes do not count
        // toward it, nor it toward pushes.
        assert!(
            permission_offers(&ledger, &cfg)
                .iter()
                .all(|o| o.capability != Capability::Fix)
        );
        ledger.pushes_declined = 1;
        assert!(permission_offers(&ledger, &cfg).is_empty());
        // Granted or switched off: nothing to offer.
        ledger.pushes_declined = 0;
        for push in [Autonomy::Auto, Autonomy::Off] {
            let cfg = DoppelConfig {
                push,
                ..DoppelConfig::default()
            };
            assert!(permission_offers(&ledger, &cfg).is_empty());
        }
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
