//! What came of the work doppel was given, over the days a [`super::Week`]
//! covers (doppel-continuity, "Show verified reductions in manual work").
//! Counted by code from the attempts' receipts (`store/delegation.rs`) and
//! the merges the ledger keeps: no model, no estimate of time saved, nothing
//! sent anywhere.
//!
//! * An **occurrence** is one subject and action (`duty:<id>` investigated),
//!   whatever its target or generation. It counts once, however many sources
//!   share it and however often raum restarted.
//! * It is **eligible** when an accepted responsibility or an outcome asked
//!   for it (a linked source of that kind, not from outside text).
//! * doppel gets credit only for an attempt it launched on its own that code
//!   settled `verified`: a worker's report, an owner-launched attempt or a
//!   receipt a caller wrote is none. An eligible occurrence counts as done
//!   **before anyone asked** only when that came before any request or hold
//!   of the owner's.
//! * The owner's explicit word that a result was wrong ([`correction`]), or a
//!   revert of its pull request, takes the credit back whenever it comes; the
//!   correction counts in its own week, on the job it corrects.
//! * The owner **stepped in** when they asked for it themselves, declined it
//!   or took it over before doppel's credited result.
//! * An interruption is unnecessary only on the owner's explicit word
//!   ([`unnecessary`]). Silence proves nothing.
//! * Whether a goal was met is never counted from an attempt here: each
//!   outcome stands on its own acceptance evidence.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::doppel::Duty;
use crate::doppel::model::Ledger;
use crate::doppel::runtime::RuntimeGap;
use crate::doppel::store::DoppelStore;
use crate::doppel::store::delegation::{
    ActionReceipt, Attempt, AttemptAction, AttemptSource, AttemptState, DecisionMode, NewReceipt,
    Provenance, ReceiptEffect, SourceKind,
};

#[cfg(test)]
mod tests;

const CORRECTED: &str = "corrected";
const UNNECESSARY: &str = "unnecessary";

/// One attempt with the sources and receipts the store keeps of it.
#[derive(Debug, Clone, Default)]
pub struct AttemptRecord {
    pub attempt: Attempt,
    pub sources: Vec<AttemptSource>,
    pub receipts: Vec<ActionReceipt>,
}

/// What a count rests on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    /// Done and verified before anyone asked for it.
    Unasked,
    /// The owner asked for it, declined it or took it over.
    SteppedIn,
    /// The owner said its result was wrong.
    Corrected,
    /// A merge doppel made by itself was reverted.
    Reverted,
    /// The owner said doppel need not have asked.
    Unnecessary,
}

/// One job a count rests on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultLink {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<i64>,
    pub project_slug: String,
    pub kind: LinkKind,
    /// The card's, duty's or pull request's title; `None` when doppel no
    /// longer keeps it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// What came of the work doppel was given in one window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Results {
    /// Occurrences an accepted responsibility or outcome asked doppel for.
    pub eligible: u32,
    /// Of those, done by doppel and verified before anyone asked, not taken
    /// back since. No rate without `eligible`.
    pub unasked: u32,
    /// Attempts doppel launched on its own whose result was verified in the
    /// window, not taken back since.
    pub verified: u32,
    /// Occurrences doppel had where the owner stepped in.
    pub stepped_in: u32,
    /// Interruptions the owner said were unnecessary.
    pub unnecessary: u32,
    /// Results the owner said were wrong.
    pub corrected: u32,
    /// Merges doppel made by itself that were reverted.
    pub reverted: u32,
    /// The jobs these rest on.
    pub links: Vec<ResultLink>,
}

impl Results {
    /// Add another project's results.
    pub fn add(&mut self, other: Results) {
        self.eligible += other.eligible;
        self.unasked += other.unasked;
        self.verified += other.verified;
        self.stepped_in += other.stepped_in;
        self.unnecessary += other.unnecessary;
        self.corrected += other.corrected;
        self.reverted += other.reverted;
        self.links.extend(other.links);
    }
}

/// The receipt of the owner's word that attempt `attempt_id`'s result was
/// wrong, for [`DoppelStore::record_receipt`]: written only from their
/// click, once per attempt.
pub fn correction(attempt_id: i64) -> NewReceipt {
    owner_note(attempt_id, CORRECTED)
}

/// The receipt of the owner's word that attempt `attempt_id` need not have
/// asked them, for [`DoppelStore::record_receipt`]: written only from their
/// click, once per attempt.
pub fn unnecessary(attempt_id: i64) -> NewReceipt {
    owner_note(attempt_id, UNNECESSARY)
}

fn owner_note(attempt_id: i64, what: &str) -> NewReceipt {
    NewReceipt {
        attempt_id,
        dedup_key: format!("a{attempt_id}:{what}"),
        mode: DecisionMode::Owner,
        effect: ReceiptEffect::Noted,
        cost_micros: None,
        note: None,
    }
}

fn is_owner_note(receipt: &ActionReceipt, what: &str) -> bool {
    receipt.mode == DecisionMode::Owner
        && receipt.effect == ReceiptEffect::Noted
        && receipt.dedup_key == format!("a{}:{what}", receipt.attempt_id)
}

/// The attempts behind a window from `since_ms`: every attempt, of any
/// generation, of each occurrence with a receipt since then or an attempt
/// still active.
pub fn attempt_records(store: &DoppelStore, slug: &str, since_ms: u64) -> Vec<AttemptRecord> {
    let mut occurrences: BTreeSet<(String, &'static str)> = store
        .active_attempts(slug)
        .into_iter()
        .map(|a| (a.subject, a.action.as_str()))
        .collect();
    let receipted: BTreeSet<i64> = store
        .receipts_since(slug, since_ms)
        .into_iter()
        .map(|r| r.attempt_id)
        .collect();
    occurrences.extend(
        receipted
            .into_iter()
            .filter_map(|id| store.attempt(slug, id))
            .map(|a| (a.subject, a.action.as_str())),
    );
    occurrences
        .into_iter()
        .map(|(subject, action)| (subject, AttemptAction::parse(action)))
        .filter(|(_, action)| *action != AttemptAction::Other)
        .flat_map(|(subject, action)| store.attempts_of(slug, &subject, action))
        .map(|attempt| AttemptRecord {
            sources: store.attempt_sources(slug, attempt.id),
            receipts: store.attempt_receipts(slug, attempt.id),
            attempt,
        })
        .collect()
}

/// What came of the work doppel was given in project `slug` between
/// `since_ms` and `now_ms`, from `records` ([`attempt_records`]), the
/// ledger's merges, and its cards and `duties` for the jobs' titles.
pub fn results(
    slug: &str,
    records: &[AttemptRecord],
    ledger: &Ledger,
    duties: &[Duty],
    since_ms: u64,
    now_ms: u64,
) -> Results {
    let within = |at: u64| since_ms <= at && at <= now_ms;
    let mut out = Results::default();
    let link = |kind, title: Option<String>, url: Option<String>, attempt_id| ResultLink {
        attempt_id,
        project_slug: slug.to_string(),
        kind,
        title,
        url,
    };
    let mut reverted_prs = BTreeSet::new();
    for merge in &ledger.merged {
        let Some(revert) = &merge.reverted else {
            continue;
        };
        reverted_prs.insert(merge.number);
        if within(revert.at_ms) {
            out.reverted += 1;
            let title = Some(format!("#{} {}", merge.number, merge.title));
            out.links.push(link(
                LinkKind::Reverted,
                title,
                Some(merge.url.clone()),
                None,
            ));
        }
    }

    let mut occurrences: BTreeMap<(&str, &str), Vec<&AttemptRecord>> = BTreeMap::new();
    for record in records
        .iter()
        .filter(|r| r.attempt.action != AttemptAction::Other)
    {
        let a = &record.attempt;
        occurrences
            .entry((a.subject.as_str(), a.action.as_str()))
            .or_default()
            .push(record);
    }
    for ((subject, _), attempts) in occurrences {
        let title = || title_of(subject, ledger, duties);
        for record in &attempts {
            let noted = |what| {
                record
                    .receipts
                    .iter()
                    .any(|r| is_owner_note(r, what) && within(r.at_ms))
            };
            if record.attempt.state == AttemptState::Verified && noted(CORRECTED) {
                out.corrected += 1;
                out.links
                    .push(link(LinkKind::Corrected, title(), None, None));
            }
            if noted(UNNECESSARY) {
                out.unnecessary += 1;
                out.links
                    .push(link(LinkKind::Unnecessary, title(), None, None));
            }
        }
        let receipts = || attempts.iter().flat_map(|r| &r.receipts);
        let sources = || attempts.iter().flat_map(|r| &r.sources);
        // In the window: still active, or something happened to it then.
        // The owner's word about it later is not a new occurrence.
        let seen = attempts.iter().any(|r| r.attempt.state.is_active())
            || receipts().any(|r| {
                within(r.at_ms) && !is_owner_note(r, CORRECTED) && !is_owner_note(r, UNNECESSARY)
            });
        if !seen {
            continue;
        }
        let delegated = sources().any(|s| {
            matches!(
                s.source.kind,
                SourceKind::Responsibility | SourceKind::Outcome
            ) && s.source.provenance != Provenance::Outside
        });
        let launched_on_its_own = attempts
            .iter()
            .any(|r| r.attempt.launched_by == Some(DecisionMode::Automatic));
        // When the owner first asked for it by hand, declined it or took
        // it over.
        let owner_at = sources()
            .filter(|s| s.source.provenance == Provenance::Owner)
            .map(|s| s.created_at_ms)
            .chain(
                receipts()
                    .filter(|r| r.effect == ReceiptEffect::Held)
                    .map(|r| r.at_ms),
            )
            .min();
        // doppel's own result, verified by code in the window and not taken
        // back. Its state and time are written with the settling receipt; a
        // receipt a caller adds changes neither.
        let mut credited: Option<(u64, i64)> = None;
        for record in &attempts {
            let a = &record.attempt;
            if a.launched_by != Some(DecisionMode::Automatic) || a.state != AttemptState::Verified {
                continue;
            }
            let Some(at) = a.settled_at_ms else {
                continue;
            };
            let corrected = record.receipts.iter().any(|r| is_owner_note(r, CORRECTED));
            let reverted = a.evidence.pr.is_some_and(|pr| reverted_prs.contains(&pr));
            if within(at) && !corrected && !reverted {
                out.verified += 1;
                credited = Some(credited.map_or((at, a.id), |c| c.min((at, a.id))));
            }
        }
        let unasked = credited.filter(|(at, _)| owner_at.is_none_or(|owner| owner > *at));
        if delegated {
            out.eligible += 1;
            if let Some((_, id)) = unasked {
                out.unasked += 1;
                out.links
                    .push(link(LinkKind::Unasked, title(), None, Some(id)));
            }
        }
        if (delegated || launched_on_its_own) && unasked.is_none() && owner_at.is_some_and(within) {
            out.stepped_in += 1;
            let id = attempts
                .iter()
                .find(|r| {
                    !r.receipts
                        .iter()
                        .any(|receipt| is_owner_note(receipt, UNNECESSARY))
                        && (r.sources.iter().any(|s| {
                            s.source.provenance == Provenance::Owner
                                && Some(s.created_at_ms) == owner_at
                        }) || r.receipts.iter().any(|receipt| {
                            receipt.effect == ReceiptEffect::Held && Some(receipt.at_ms) == owner_at
                        }))
                })
                .map(|r| r.attempt.id);
            out.links.push(link(LinkKind::SteppedIn, title(), None, id));
        }
    }
    out
}

/// The title of the card (`card:<id>`) or duty (`duty:<id>`) `subject`
/// names, from the ledger, what doppel remembers telling, or `duties`.
fn title_of(subject: &str, ledger: &Ledger, duties: &[Duty]) -> Option<String> {
    if let Some(id) = subject.strip_prefix("card:") {
        return ledger
            .items
            .iter()
            .find(|i| i.id == id)
            .map(|i| i.title.clone())
            .or_else(|| {
                ledger
                    .memory
                    .iter()
                    .find(|r| r.id == id)
                    .map(|r| r.title.clone())
            });
    }
    let id = subject.strip_prefix("duty:")?;
    duties.iter().find(|d| d.id == id).map(|d| d.title.clone())
}

/// How much of `since_ms..until_ms` the `gaps` (raum closed) cover, each moment
/// once. Optional GitHub checks during that time have separate coverage.
pub fn unobserved_ms(gaps: &[RuntimeGap], since_ms: u64, until_ms: u64) -> u64 {
    let mut spans: Vec<(u64, u64)> = gaps
        .iter()
        .map(|g| (g.from_ms.max(since_ms), g.to_ms.min(until_ms)))
        .filter(|(from, to)| from < to)
        .collect();
    spans.sort_unstable();
    let (mut total, mut end) = (0, since_ms);
    for (from, to) in spans {
        let from = from.max(end);
        if to > from {
            total += to - from;
            end = to;
        }
    }
    total
}
