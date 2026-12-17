//! A fix's push and the merge of its pull request as shared attempts
//! (`delegation.rs`), for `publish::push_and_open` and
//! `DoppelService::merge_own_fix_with`.
//!
//! **Keyed by exactly what leaves raum.** A push by its card, the branch it
//! goes to and the commit ([`push_key`]); a merge by its card, the pull
//! request and the head it is merged at ([`merge_key`]). The same push or
//! merge asked for twice (a turn's end and a start's resume, two beats) is
//! one attempt; a new commit or a new head is new work.
//!
//! **Launched at the last check.** The checks that decide a push or a merge
//! stay where they are (`publish::unasked_now`,
//! `DoppelService::may_merge_fix`); once they let it go, right before it
//! leaves raum, the attempt launches ([`launch`]): the owner's hold, and its
//! one `launched` receipt, committed first. It is settled by what was seen
//! ([`finish`]): verified once the remote shows the commit or GitHub
//! confirms the merge; cancelled when nothing left raum; uncertain when that
//! is not known.
//!
//! **Fails closed.** doppel starts no push or merge again whose earlier
//! attempt may have taken effect and shows nothing
//! ([`Publication::Unproven`]): a push is adopted only when the remote shows
//! exactly the commit raum recorded it was about to push ([`adopt`]), else
//! it asks the developer; a merge waits. The developer's Allow is an
//! explicit try again. A merge GitHub may have made counts toward the day's cap until it
//! provably did not happen ([`merges_launched_since`]). Results are taken
//! from the card by exact identity only ([`push_seen`], [`merge_seen`]),
//! after a restart (`delegation::observe`) and on every beat
//! ([`reconcile_merges`]).

use std::collections::HashSet;
use std::path::Path;

use raum_core::doppel::publish::Destination;
use raum_core::doppel::store::delegation::{
    Attempt, AttemptAction, AttemptKey, AttemptSource, AttemptState, ClaimRefusal, DecisionMode,
    Evidence, Grant, Observation, Overlap, ReceiptEffect, RecoveryStep, Repository, ReserveRequest,
    Settled, Settlement, SourceKind, recovery_step,
};
use raum_core::doppel::{DoppelItem, DoppelStore, Ledger};
use tracing::{info, warn};

use super::{Claim, Claimed, card_subject, claim, fnv1a, own_source, owner_source, repository_of};

/// The note of a push or merge that never launched: nothing left raum.
pub const NOT_SENT: &str = "nothing left raum";

/// Longest push target kept as it is; a longer one is kept as its hash.
const MAX_TARGET: usize = 200;

// ---- keys ------------------------------------------------------------------------

/// The key of pushing exactly `sha` to `dest`'s branch for card `item_id`.
pub fn push_key(item_id: &str, dest: &Destination, sha: &str) -> AttemptKey {
    let target = format!("{}@{sha}", dest.branch);
    let target = if target.len() <= MAX_TARGET {
        target
    } else {
        format!("h:{:016x}", fnv1a(target.as_bytes()))
    };
    AttemptKey::new(card_subject(item_id), AttemptAction::Push, target)
}

/// The key of merging pull request `number` of card `item_id` at exactly
/// `head`.
pub fn merge_key(item_id: &str, number: u64, head: &str) -> AttemptKey {
    AttemptKey::new(
        card_subject(item_id),
        AttemptAction::Merge,
        format!("#{number}@{head}"),
    )
}

/// The checkout a fix's worktree was made from, whose shared git directory
/// is `common`: the project's repository, as `delegation::repository_of`
/// names it. Runs git.
pub fn checkout_of(common: &str) -> Repository {
    let dir = Path::new(common);
    let root = match dir.file_name() {
        Some(name) if name == ".git" => dir.parent().unwrap_or(dir),
        _ => dir,
    };
    repository_of(root)
}

// ---- claims ------------------------------------------------------------------------

/// What claiming a push or a merge came to.
#[derive(Debug)]
pub enum Publication {
    /// A new attempt for this request: [`launch`] it right before it leaves
    /// raum, then [`finish`] it.
    Start(Box<Claim>),
    /// Its attempt is verified: nothing leaves raum again for it.
    Done,
    /// An attempt of it launched and nothing shows whether it took effect:
    /// nothing leaves raum again on doppel's own. Adopt it on exact
    /// evidence ([`adopt`]), or leave it to the developer.
    Unproven(Box<Attempt>),
    /// Not on this request, and why: the owner's hold, failures that wait,
    /// a record that cannot be read.
    Refused(ClaimRefusal),
}

/// Claim pushing exactly `sha` to `dest` for card `item_id`: the
/// developer's Allow (`owner`, an explicit try again over one left
/// uncertain), else doppel's own. doppel's own also finds an earlier
/// attempt of exactly this push unproven when it launched and was then
/// cancelled without anything seen (a restart that found the project
/// pointing elsewhere): the remote decides that one too.
#[allow(clippy::too_many_arguments)]
pub fn claim_push(
    store: &DoppelStore,
    slug: &str,
    repository: Repository,
    item_id: &str,
    dest: &Destination,
    sha: &str,
    owner: bool,
    now_ms: u64,
) -> Publication {
    let key = push_key(item_id, dest, sha);
    if !owner && let Some(left) = launched_then_cancelled(store, slug, &key) {
        return Publication::Unproven(Box::new(left));
    }
    let subject = card_subject(item_id);
    let source = if owner {
        owner_source(SourceKind::Click, &subject)
    } else {
        own_source(SourceKind::Other, &subject, false)
    };
    let request = ReserveRequest {
        repository,
        key,
        source,
        explicit_retry: owner,
    };
    publication(store, slug, &request, now_ms)
}

/// Claim merging pull request `number` of card `item_id` at exactly `head`,
/// as doppel's own.
pub fn claim_merge(
    store: &DoppelStore,
    slug: &str,
    repository: Repository,
    item_id: &str,
    number: u64,
    head: &str,
    now_ms: u64,
) -> Publication {
    let subject = card_subject(item_id);
    let request = ReserveRequest {
        repository,
        key: merge_key(item_id, number, head),
        source: own_source(SourceKind::Other, &subject, false),
        explicit_retry: false,
    };
    publication(store, slug, &request, now_ms)
}

fn publication(
    store: &DoppelStore,
    slug: &str,
    request: &ReserveRequest,
    now_ms: u64,
) -> Publication {
    match claim(store, slug, request, now_ms) {
        Ok(Claimed::Start(claim)) => Publication::Start(Box::new(claim)),
        Ok(Claimed::Joined(attempt)) if attempt.state == AttemptState::Verified => {
            Publication::Done
        }
        Ok(Claimed::Joined(attempt)) => Publication::Unproven(attempt),
        Ok(Claimed::Refused(why)) => Publication::Refused(why),
        Err(e) => {
            warn!(project = slug, error = %e, "doppel: claiming a push or merge failed");
            Publication::Refused(ClaimRefusal::Unreadable)
        }
    }
}

/// The last attempt of exactly `key` that launched and was then cancelled:
/// nothing seen settled it.
fn launched_then_cancelled(store: &DoppelStore, slug: &str, key: &AttemptKey) -> Option<Attempt> {
    store
        .attempts_of(slug, &key.subject, key.action)
        .into_iter()
        .rev()
        .find(|a| a.target == key.target && a.launched_at_ms.is_some())
        .filter(|a| a.state == AttemptState::Cancelled)
}

/// Launch `claim` right before its push or merge leaves raum, once the
/// checks that decide it let it go: the owner's hold, the project's
/// repository, and its one `launched` receipt, committed first. `true`:
/// launched, now or at an earlier call.
pub fn launch(
    claim: &mut Claim,
    repository: &Repository,
    evidence: &Evidence,
    now_ms: u64,
) -> bool {
    if claim.attempt().state == AttemptState::Running {
        return true;
    }
    let decided = |_: &AttemptSource| Grant::Allowed;
    match claim.launch(repository, &Overlap::Clear, decided, evidence, now_ms) {
        Ok(_) => true,
        Err(why) => {
            info!(subject = %claim.attempt().subject, ?why, "doppel: a push or merge did not launch");
            false
        }
    }
}

/// Settle `claim` by what was seen: once launched, as `state` with `note`;
/// never launched, cancelled, as nothing left raum.
pub fn finish(claim: Option<Claim>, state: AttemptState, note: &str, now_ms: u64) {
    let Some(claim) = claim else {
        return;
    };
    if claim.attempt().state == AttemptState::Running {
        claim.settle(state, note, None, now_ms);
    } else {
        claim.settle(AttemptState::Cancelled, NOT_SENT, None, now_ms);
    }
}

/// Adopt `attempt`, a push that may have taken effect, on exact evidence the
/// caller saw. `false`: it had settled otherwise, or could not be written.
pub fn adopt(store: &DoppelStore, slug: &str, attempt: &Attempt, note: &str, now_ms: u64) -> bool {
    let adopted = Settlement::new(AttemptState::Verified, DecisionMode::Recovery)
        .note(note)
        .adopted(true);
    match store.settle_attempt(slug, attempt.id, &adopted, now_ms) {
        Ok(Settled::Now(_)) => true,
        Ok(Settled::Already(_) | Settled::Missing) => false,
        Err(e) => {
            warn!(project = slug, error = %e, "doppel: adopting a push failed");
            false
        }
    }
}

// ---- what the card shows -------------------------------------------------------------

/// What card `item` shows of push attempt `attempt`, by exact identity:
/// raum's confirmed record of pushing exactly its commit to exactly the
/// card's destination, or the card's pushed commit being it. Nothing else
/// proves it.
pub fn push_seen(item: &DoppelItem, attempt: &Attempt) -> Observation {
    let Some(commit) = attempt.evidence.commit.as_deref().filter(|c| !c.is_empty()) else {
        return Observation::Unknown;
    };
    let recorded = item
        .fix_push_receipt
        .as_ref()
        .zip(item.fix_destination.as_ref())
        .is_some_and(|(receipt, dest)| {
            receipt.confirmed
                && receipt.is_for(&item.id, dest, commit)
                && push_key(&item.id, dest, commit).target == attempt.target
        });
    if recorded || item.fix_pushed.as_deref() == Some(commit) {
        Observation::Succeeded { cost_micros: None }
    } else {
        Observation::Unknown
    }
}

/// What card `item` shows of merge attempt `attempt`: its pull request by
/// number, merged at exactly the head it was to be merged at, or closed
/// without a merge. Merged at another head was not this attempt's merge,
/// and an open one may not be polled since: both show nothing.
pub fn merge_seen(item: &DoppelItem, attempt: &Attempt) -> Observation {
    let pr = item
        .pr
        .as_ref()
        .filter(|pr| attempt.evidence.pr.is_none_or(|n| n == pr.number));
    let Some(pr) = pr else {
        return Observation::Unknown;
    };
    let head = attempt.evidence.commit.as_deref();
    match pr.state.as_str() {
        "merged" if head.is_none_or(|h| pr.head_sha.as_deref() == Some(h)) => {
            Observation::Succeeded { cost_micros: None }
        }
        "closed" => Observation::Failed("the pull request was closed without a merge".to_string()),
        _ => Observation::Unknown,
    }
}

/// Settle the project's merges left uncertain by what `ledger` shows now
/// ([`merge_seen`]): merged at exactly their head, adopted; closed, failed.
/// The rest stay as they are. Returns how many were settled.
pub fn reconcile_merges(store: &DoppelStore, slug: &str, ledger: &Ledger, now_ms: u64) -> usize {
    let mut settled = 0;
    let uncertain = store
        .active_attempts(slug)
        .into_iter()
        .filter(|a| a.action == AttemptAction::Merge && a.state == AttemptState::Uncertain);
    for attempt in uncertain {
        let item = attempt
            .subject
            .strip_prefix("card:")
            .and_then(|id| ledger.items.iter().find(|i| i.id == id));
        let Some(item) = item else {
            continue;
        };
        let step = recovery_step(&attempt, None, &merge_seen(item, &attempt));
        if step == RecoveryStep::Keep {
            continue;
        }
        match store.recover_attempt(slug, &attempt, &step, now_ms) {
            Ok(Some(_)) => settled += 1,
            Ok(None) => {}
            Err(e) => warn!(project = slug, error = %e, "doppel: settling a merge failed"),
        }
    }
    settled
}

/// How many merges doppel launched in project `slug` since `since_ms` that
/// did not provably fail to happen: one GitHub may have made counts, so a
/// merge a crash kept from the ledger still counts toward the day's cap.
pub fn merges_launched_since(store: &DoppelStore, slug: &str, since_ms: u64) -> usize {
    let receipts = store.receipts_since(slug, since_ms);
    let merge = format!("{} ", AttemptAction::Merge.as_str());
    let undone: HashSet<i64> = receipts
        .iter()
        .filter(|r| matches!(r.effect, ReceiptEffect::Cancelled | ReceiptEffect::Failed))
        .map(|r| r.attempt_id)
        .collect();
    receipts
        .iter()
        .filter(|r| {
            r.effect == ReceiptEffect::Launched
                && r.target.starts_with(&merge)
                && !undone.contains(&r.attempt_id)
        })
        .count()
}
