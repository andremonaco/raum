//! Standing failures (gap 1): a failure doppel saw stays a live condition
//! until a watch that covered it, completely and in that beat, answers
//! without it. A key that only went missing from the ledger's facts closes
//! nothing: a watch that was blind, capped or not polled, or a look reset
//! after failed runs, is not evidence that it is over.

use std::collections::{BTreeMap, BTreeSet};

use super::engine::{Outcome, watch_of};
use super::{Actor, Anchor, DutyKind, DutyState, Evidence, EvidenceSource, NewDuty, Opened};
use crate::doppel::model::{ItemStatus, Ledger};
use crate::doppel::origin::Origin;
use crate::doppel::store::{DoppelStore, DutyFilter};
use crate::doppel::{
    WATCH_AUDIT, WATCH_CI, WATCH_DEPLOYMENTS, WATCH_OPERATIONS, WATCH_SECURITY_ALERTS,
};
use crate::store::StoreError;

#[cfg(test)]
mod tests;

/// A condition seen failing again is rewritten for that alone at most this
/// often.
const OBSERVED_REWRITE_MS: u64 = 5 * 60 * 1000;
/// The step every condition is in.
const STEP_FAILING: &str = "failing";

/// Whether a fact key names a failure whose meaning code knows: a red
/// workflow on the default branch, a failing deployment, an audit finding,
/// a failing health check, or one open high or critical security alert.
/// Counts and aggregates (`security_alerts:lower`, `issues:open`), pull
/// requests, Dependabot and the user's own watches are not.
#[must_use]
pub fn is_condition_key(key: &str) -> bool {
    let Some((watch, rest)) = key.split_once(':') else {
        return false;
    };
    if rest.is_empty() || rest == "open" {
        return false;
    }
    match watch {
        WATCH_CI | WATCH_DEPLOYMENTS | WATCH_AUDIT | WATCH_OPERATIONS => true,
        WATCH_SECURITY_ALERTS => rest.chars().all(|c| c.is_ascii_digit()),
        _ => false,
    }
}

/// Whether `key` is still reported: a fact that has not cleared, or a
/// health check whose last run failed ([`Ledger::still_reported`]).
#[must_use]
pub fn failing_now(ledger: &Ledger, key: &str) -> bool {
    ledger.still_reported(key)
}

fn probe_id(key: &str) -> Option<&str> {
    key.strip_prefix(WATCH_OPERATIONS)?.strip_prefix(':')
}

fn source_of(key: &str) -> EvidenceSource {
    if probe_id(key).is_some() {
        EvidenceSource::Probe
    } else {
        EvidenceSource::Watch
    }
}

/// Bring the project's conditions up to this beat, every beat:
///
/// - open one for every condition key failing now (this beat's outcomes,
///   or still in the facts), unless its watch is switched off;
/// - close one only on a passing outcome for its key this beat, with that
///   answer as dated evidence;
/// - drop one whose watch (or health check) was switched off;
/// - keep who acts next current: an agent while a session claimed a card
///   about it or a live fix waits for it to go, else the developer.
pub fn sync_conditions(
    store: &DoppelStore,
    slug: &str,
    ledger: &Ledger,
    outcomes: &BTreeMap<String, Outcome>,
    muted: &dyn Fn(&str) -> bool,
    now_ms: u64,
) -> Result<(), StoreError> {
    let live = store.duties(slug, DutyFilter::Live);
    let fixing: BTreeSet<&str> = live
        .iter()
        .filter(|d| d.kind == DutyKind::Fix)
        .flat_map(|d| d.anchor.keys.iter().map(String::as_str))
        .collect();
    let owner = |key: &str| {
        let claimed = ledger
            .items
            .iter()
            .any(|i| i.status == ItemStatus::Claimed && i.sources.iter().any(|s| s == key));
        if claimed || fixing.contains(key) {
            Actor::Agent
        } else {
            Actor::Developer
        }
    };
    let switched_off = |key: &str| {
        muted(watch_of(key))
            || probe_id(key)
                .is_some_and(|id| !ledger.knowledge.runnable_probes().any(|p| p.id == id))
    };

    for duty in live.iter().filter(|d| d.kind == DutyKind::Condition) {
        let key = duty.subject.as_str();
        if switched_off(key) {
            store.update_duty(slug, &duty.id, now_ms, |d| {
                d.state = DutyState::Dropped;
                d.result = Some("The check was switched off.".to_string());
                d.evidence.push(Evidence {
                    source: source_of(key),
                    at_ms: now_ms,
                    text: "switched off".to_string(),
                    ..Evidence::default()
                });
                true
            })?;
            continue;
        }
        let actor = owner(key);
        match outcomes.get(key) {
            Some(outcome) if !outcome.failing => {
                store.update_duty(slug, &duty.id, now_ms, |d| {
                    d.state = DutyState::Done;
                    d.result = Some("No longer reported.".to_string());
                    d.observed_at_ms = outcome.at_ms;
                    d.evidence.push(Evidence {
                        source: source_of(key),
                        at_ms: outcome.at_ms,
                        text: format!("{} answered without it", watch_of(key)),
                        ..Evidence::default()
                    });
                    true
                })?;
            }
            Some(outcome) => {
                let stale =
                    outcome.at_ms.saturating_sub(duty.observed_at_ms) >= OBSERVED_REWRITE_MS;
                if stale || duty.next_actor != actor {
                    store.update_duty(slug, &duty.id, now_ms, |d| {
                        d.observed_at_ms = d.observed_at_ms.max(outcome.at_ms);
                        d.next_actor = actor;
                        true
                    })?;
                }
            }
            None => {
                if duty.next_actor != actor {
                    store.update_duty(slug, &duty.id, now_ms, |d| {
                        d.next_actor = actor;
                        true
                    })?;
                }
            }
        }
    }

    let mut keys: BTreeSet<&str> = outcomes
        .iter()
        .filter(|(_, o)| o.failing)
        .map(|(k, _)| k.as_str())
        .collect();
    keys.extend(ledger.facts.keys().map(String::as_str));
    let probe_keys: Vec<String> = ledger
        .knowledge
        .runnable_probes()
        .map(|p| format!("{WATCH_OPERATIONS}:{}", p.id))
        .collect();
    keys.extend(probe_keys.iter().map(String::as_str));
    for key in keys {
        let failing = outcomes
            .get(key)
            .map_or_else(|| failing_now(ledger, key), |o| o.failing);
        if !failing || !is_condition_key(key) || switched_off(key) {
            continue;
        }
        let opened = store.open_duty(
            slug,
            new_condition(ledger, key, outcomes.get(key), owner(key), now_ms),
            now_ms,
        )?;
        if let Opened::Refused(why) = opened {
            tracing::warn!(project = slug, key, why, "doppel: condition not opened");
        }
    }
    Ok(())
}

/// A condition for `key`, dated from when its fact was first seen, so a
/// project that had the failure before conditions existed gets the right
/// "since".
fn new_condition(
    ledger: &Ledger,
    key: &str,
    outcome: Option<&Outcome>,
    actor: Actor,
    now_ms: u64,
) -> NewDuty {
    let fact = ledger.facts.get(key);
    let title = match (fact, probe_id(key)) {
        (Some(f), _) if !f.summary.trim().is_empty() => f.summary.trim().to_string(),
        (_, Some(id)) => {
            let purpose = ledger
                .knowledge
                .probes
                .iter()
                .find(|p| p.id == id)
                .map_or(id, |p| p.purpose.as_str());
            format!("Health check failing: {purpose}")
        }
        _ => key.to_string(),
    };
    let since = fact
        .map(|f| f.first_seen_ms)
        .filter(|&t| t > 0 && t <= now_ms);
    let seen_at = outcome
        .filter(|o| o.failing)
        .map(|o| o.at_ms)
        .or(since)
        .unwrap_or(now_ms);
    NewDuty {
        kind: DutyKind::Condition,
        subject: key.to_string(),
        title: title.clone(),
        state: DutyState::Open,
        next_actor: actor,
        step: STEP_FAILING.to_string(),
        anchor: Anchor {
            keys: vec![key.to_string()],
            ..Anchor::default()
        },
        evidence: vec![Evidence {
            source: source_of(key),
            at_ms: seen_at,
            text: title,
            ..Evidence::default()
        }],
        origin: Origin::ObservedByCode,
        created_at_ms: since,
        observed_at_ms: seen_at,
        ..NewDuty::default()
    }
}
