//! What doppel learns from, captured where it happens (plan 70, L1): the
//! developer's clicks on what doppel showed, and what doppel or an agent
//! did on its own, kept as episodes (`raum_core::doppel::learning`). Typed
//! prompts are not captured here: the journal keeps them with their author,
//! and messages to doppel stay in the thread.

use raum_core::doppel::learning;
use raum_core::doppel::{Actor, Episode, Ledger};
use tracing::warn;

use super::DoppelService;
use super::service::now_ms;

#[cfg(test)]
mod tests;

/// Keep `episode`. A failure is logged and never stands in the way of what
/// the click or the act did.
pub(super) fn record(svc: &DoppelService, slug: &str, episode: Option<Episode>) {
    let Some(episode) = episode else {
        return;
    };
    if let Err(e) = svc.store().append_episode(slug, &episode) {
        warn!(project = slug, error = %e, "doppel: episode not kept");
    }
}

/// Apply the developer's click on card `id` to the ledger with `change`
/// and, when it changed something, keep the click as `verdict`. Returns
/// whether `change` changed something.
pub(super) fn clicked_card(
    svc: &DoppelService,
    slug: &str,
    id: &str,
    verdict: &str,
    change: impl FnOnce(&mut Ledger, u64) -> bool,
) -> bool {
    let mut episode = None;
    svc.mutate(slug, |ledger, now| {
        let did = change(ledger, now);
        if did {
            episode = Some(learning::click_on_card(ledger, id, verdict, now));
        }
        did
    });
    let changed = episode.is_some();
    record(svc, slug, episode);
    changed
}

/// The developer clicked `verdict` on card `id`, a click that changes
/// nothing in the ledger by itself (starting a fix). Nothing is kept for a
/// card that is gone.
pub(super) fn clicked_on_card(svc: &DoppelService, slug: &str, id: &str, verdict: &str) {
    let ledger = svc.ledger(slug);
    if ledger.items.iter().any(|i| i.id == id) {
        let episode = learning::click_on_card(&ledger, id, verdict, now_ms());
        record(svc, slug, Some(episode));
    }
}

/// The developer clicked `verdict` on something that is not a card: a
/// question doppel asked, a check, a permission, a lesson.
pub(super) fn clicked(svc: &DoppelService, slug: &str, subject: &str, text: &str, verdict: &str) {
    let episode = learning::click(subject, text, verdict, now_ms());
    record(svc, slug, Some(episode));
}

/// doppel, or an agent session, acted on card `id` on its own.
pub(super) fn acted_on_card(
    svc: &DoppelService,
    slug: &str,
    id: &str,
    actor: Actor,
    verdict: &str,
    session: Option<&str>,
) {
    let episode = learning::act_on_card(&svc.ledger(slug), id, actor, verdict, session, now_ms());
    record(svc, slug, Some(episode));
}

/// doppel did something on its own that is not about a card.
pub(super) fn acted(svc: &DoppelService, slug: &str, subject: &str, text: &str, verdict: &str) {
    let episode = learning::act(subject, text, verdict, now_ms());
    record(svc, slug, Some(episode));
}
