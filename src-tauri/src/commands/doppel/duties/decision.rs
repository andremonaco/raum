//! Decisions an investigation ended in (plan 40, P4.5): the duty opened when
//! a report lands on a card, and settled as soon as the developer acts on
//! the card or answers the message that carries it.

use std::collections::BTreeSet;

use raum_core::doppel::duty::decision::{self, Decision};
use raum_core::doppel::duty::{DutyKind, Opened};
use raum_core::doppel::{
    DoppelStore, DutyFilter, Ledger, ReplyCertainty, ThreadMessage, ThreadRole,
};
use tauri::{AppHandle, Manager, Runtime};
use tracing::warn;

use super::super::service::{DoppelService, now_ms};

/// Characters of the report the thread shows; the rest is on the card.
const GIST_CHARS: usize = 280;

/// The thread messages carrying a live decision that the developer
/// answered: a reply they chose (explicit) always counts; one that only
/// followed the message (probable) counts when it changed something, so a
/// "thanks" under the report does not settle its question.
pub(in super::super) fn replied(store: &DoppelStore, slug: &str) -> BTreeSet<u64> {
    let mut seqs = BTreeSet::new();
    for duty in store
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Decision)
    {
        let Some(seq) = duty.anchor.message_seq else {
            continue;
        };
        let answered = store
            .answers_to(slug, seq)
            .into_iter()
            .filter(|m| m.role == ThreadRole::User)
            .any(|m| match m.reply_certainty {
                Some(ReplyCertainty::Explicit) => true,
                Some(ReplyCertainty::Probable) => !store.effects_for(slug, m.seq).is_empty(),
                None => false,
            });
        if answered {
            seqs.insert(seq);
        }
    }
    seqs
}

/// Settle the live decision duties whose card was acted on or whose message
/// was answered. Returns whether any changed.
pub(super) fn settle_from_items(store: &DoppelStore, slug: &str, ledger: &Ledger) -> bool {
    settle_at(store, slug, ledger, now_ms())
}

fn settle_at(store: &DoppelStore, slug: &str, ledger: &Ledger, now: u64) -> bool {
    let replied = replied(store, slug);
    match decision::settle_from_items(store, slug, ledger, &replied, now) {
        Ok(changed) => changed,
        Err(e) => {
            warn!(error = %e, project = slug, "doppel: decisions not settled");
            false
        }
    }
}

/// Run on every change doppel tells the frontend about: a decision whose
/// card was just acted on stops waiting at once, not only on the next beat.
/// Reads the store directly, so it is safe whatever lock the caller holds
/// but the store's own.
pub(in super::super) fn settle_now<R: Runtime>(app: &AppHandle<R>, slug: &str) {
    let Some(svc) = app.try_state::<DoppelService>() else {
        return;
    };
    let store = svc.store();
    if store
        .duties(slug, DutyFilter::Live)
        .iter()
        .all(|d| d.kind != DutyKind::Decision)
    {
        return;
    }
    let mut ledger = store.load_ledger(slug);
    ledger.tick(now_ms());
    settle_at(store, slug, &ledger, now_ms());
}

/// The start of a report for the thread, without its decision line.
fn gist(report: &str) -> String {
    let body = decision::report_body(report).trim();
    let gist: String = body.chars().take(GIST_CHARS).collect();
    if gist.len() < body.len() {
        format!("{}… (full report on the card)", gist.trim_end())
    } else {
        gist
    }
}

impl DoppelService {
    /// A finished investigation of card `item_id`: read the decision its
    /// report ends with, open the decision duty, and post the one message
    /// that carries both (bound to the card and the duty). Returns the
    /// decision, for the caller to apply to the card with the report in the
    /// same ledger write. Nothing here starts a run or a fix. `web`: the run
    /// could read web pages, so its report is outside text like one on a
    /// card raised from outside text: "not a real problem" then asks the
    /// developer to close the card instead of closing it.
    pub(in super::super) fn record_decision(
        &self,
        slug: &str,
        item_id: &str,
        report: &str,
        web: bool,
        now: u64,
    ) -> Decision {
        let ledger = self.ledger(slug);
        let item = ledger.items.iter().find(|i| i.id == item_id);
        let decision = Decision::read(report, web || item.is_some_and(|i| i.outside_input));
        let duty_id = item.and_then(|item| {
            match self
                .store()
                .open_duty(slug, decision::new_decision(item, &decision, now), now)
            {
                Ok(Opened::New(duty) | Opened::Existing(duty)) => Some(duty.id),
                Ok(Opened::Refused(why)) => {
                    warn!(
                        project = slug,
                        item = item_id,
                        why,
                        "doppel: decision not followed"
                    );
                    None
                }
                Err(e) => {
                    warn!(project = slug, error = %e, "doppel: decision not followed");
                    None
                }
            }
        });
        let message = ThreadMessage {
            at_ms: now,
            role: ThreadRole::Doppel,
            text: decision.message(&gist(report)),
            item_id: Some(item_id.to_string()),
            duty_id: duty_id.clone(),
            ..ThreadMessage::default()
        };
        match self.append(slug, message) {
            Ok(posted) => {
                if let Some(id) = &duty_id
                    && let Err(e) = self.store().update_duty(slug, id, now, |d| {
                        d.anchor.message_seq = Some(posted.seq);
                        true
                    })
                {
                    warn!(project = slug, error = %e, "doppel: decision not bound to its message");
                }
            }
            Err(e) => warn!(error = %e, project = slug, "doppel: thread append failed"),
        }
        decision
    }
}
