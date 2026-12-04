//! Decisions settled from what happened to their card (P4.5). Until then
//! nothing settles here.

use raum_core::doppel::{DoppelStore, Ledger};

/// Settle the live decision duties whose card was acted on. Returns
/// whether any changed.
pub(super) fn settle_from_items(_store: &DoppelStore, _slug: &str, _ledger: &Ledger) -> bool {
    false
}
