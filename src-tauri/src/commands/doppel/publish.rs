//! raum's publisher: no fix pushes itself. A fix session runs in a sandbox
//! that can commit but never reach a remote. Once the fix has a commit,
//! raum pushes exactly that commit to the destination recorded when the fix
//! started and opens the pull request in one of two cases:
//!
//! - the developer said to handle the fix's stage of their work in the
//!   setup (`DoppelConfig::pushes_for`), and nothing about the fix asks
//!   first ([`unasked`]): it came from the project, not from text written
//!   outside it, and changes no CI, publishing, what agents read, git hooks
//!   or doppel's own files ([`rules::asks_first`]);
//! - otherwise doppel asks once whether to push it (a `publish` duty, its
//!   text written by code from what is stored), and the developer's Allow on
//!   that question pushes.
//!
//! There is no other way a fix is pushed: no offer or model output lets raum
//! push one. Every step is code; no model takes part, and no model output
//! can raise, answer or redirect the question.
//!
//! Nothing pushes a fix's branch before that: the fix session cannot reach
//! a remote. Should the branch be on the remote anyway, raum does not push
//! over it.
//!
//! Triggered when the fix's session finishes a turn
//! (`DoppelService::on_turn_end`) and after a start
//! (`runtime::resume_publishing`). Every outcome is posted once, and a retry
//! of a commit already pushed does nothing.
//!
//! Whether a fix goes without asking is read again when the push would
//! leave raum, not when its turn ended ([`unasked_now`]): [`unasked`] and
//! the shared decision on the push ([`policy_hold`]) on the files and the
//! ledger as they are then, and once more right before the push and before
//! its pull request is opened. What changed in between (a pause, a revoked
//! fix, a takeover, a stage lowered, a file that no longer reads) leaves
//! the commit where it is and asks instead.
//!
//! Each push is on record before it leaves raum (`PushReceipt` on the card:
//! under whose authority, which repository, destination and commit), then
//! confirmed once the remote shows the commit and bound to its pull request.
//! A publication a quit cut off resumes under the narrower of the authority
//! it started with and the one it resumes under; a commit found on the
//! remote that raum had not recorded has no authority raum can show. Only an
//! automatic push on record lets doppel merge the fix on its own
//! ([`merge_decision`]), and only for exactly the pull request and head it
//! selected.
//!
//! Git runs with the repository's shared git directory (`--git-dir`), never
//! inside the fix's worktree, whose per-worktree config the fix could have
//! written; the push runs without hooks (`--no-verify`, `core.hooksPath`
//! pointed at nothing) and never forced, with the developer's own
//! credentials, in raum's process.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, LazyLock, Mutex};

use raum_core::config::{DoppelConfig, DoppelOverlay, resolve_doppel_config};
use raum_core::doppel::duty::publish as hold;
use raum_core::doppel::duty::{DutyKind, DutyState, Opened, Tell};
use raum_core::doppel::model::{PushAuthority, PushReceipt};
use raum_core::doppel::policy::{Action, Context, Live};
use raum_core::doppel::publish::{self as rules, Destination, short_sha};
use raum_core::doppel::store::delegation::{AttemptState, Evidence};
use raum_core::doppel::tally::DAY_MS;
use raum_core::doppel::{
    DoppelItem, DutyFilter, ItemStatus, Ledger, ThreadRole, WATCH_CI, WATCH_DEPLOYMENTS,
};
use raum_core::store::ConfigStore;
use tauri::{AppHandle, Manager, Runtime};
use tracing::{info, warn};

use super::DoppelService;
use super::delegation::publication::{self, Publication};
use super::service::now_ms;
use crate::commands::github::DependabotMergeOutcome;
use crate::git::git_common_dir;

/// What one publish attempt came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PublishOutcome {
    /// Pushed (or already on the remote) with this pull request open.
    Opened(u64),
    /// doppel asked whether to push this commit; it waits for the answer.
    Asked(String),
    /// Left to the developer, and why (said once on the card).
    HandedOver(String),
    /// The fix's branch has nothing its base does not have.
    NothingToPush,
    /// Not a fix raum publishes now, and why (for the log).
    Skipped(&'static str),
}

/// What the publisher needs from the rest of raum: the pull request. The
/// app's is [`AppEnv`]; tests give their own.
pub(crate) trait PublishEnv: Send + Sync {
    /// The open pull request of `dest.branch` into `dest.base`, opened with
    /// `title` and `body` when there is none. Its number.
    fn pull_request(
        &self,
        common: &str,
        dest: &Destination,
        title: &str,
        body: &str,
    ) -> impl Future<Output = Result<u64, String>> + Send;
}

/// What raum publishes: the fix of a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PublishKind {
    /// The card's id.
    Fix(String),
}

impl PublishKind {
    /// What a push question names (`<item id>`), and the lock key.
    pub(crate) fn target(&self) -> String {
        match self {
            Self::Fix(id) => id.clone(),
        }
    }

    /// The kind a push question's target names.
    fn from_target(target: &str) -> Self {
        Self::Fix(target.to_string())
    }
}

/// What the publisher reads of what it publishes, from the ledger.
#[derive(Debug, Clone)]
struct Subject {
    kind: PublishKind,
    /// The card, for a fix: what its posts and push question hang on.
    item_id: Option<String>,
    /// The card's title.
    title: String,
    destination: Option<Destination>,
    worktree: Option<String>,
    branch: String,
    handed_over: bool,
    taken_over: bool,
    live: bool,
    pushed: Option<String>,
    /// What raum recorded of its last push of the fix.
    receipt: Option<PushReceipt>,
    why: String,
    /// The titles of the cards that joined it: the same change settles them.
    also: Vec<String>,
    evidence: Vec<String>,
}

impl Subject {
    fn load(svc: &DoppelService, slug: &str, kind: &PublishKind) -> Option<Self> {
        let ledger = svc.ledger(slug);
        match kind {
            PublishKind::Fix(id) => {
                let item = ledger.items.iter().find(|i| &i.id == id)?;
                Some(Self {
                    kind: kind.clone(),
                    item_id: Some(id.clone()),
                    title: item.title.clone(),
                    destination: item.fix_destination.clone(),
                    worktree: item.fix_worktree.clone(),
                    branch: item.fix_branch.clone().unwrap_or_default(),
                    handed_over: item.fix_handed_over,
                    taken_over: item.fix_taken_over,
                    live: item.status.is_live(),
                    pushed: item.fix_pushed.clone(),
                    receipt: item.fix_push_receipt.clone(),
                    why: item.why.clone(),
                    also: item.joined.iter().map(|j| j.title.clone()).collect(),
                    evidence: item.evidence.clone(),
                })
            }
        }
    }

    /// The push question's subject target.
    fn target(&self) -> String {
        self.kind.target()
    }

    /// Change the ledger's record of it; `f` says whether it changed.
    fn update(&self, svc: &DoppelService, slug: &str, f: impl FnOnce(&mut DoppelItem) -> bool) {
        svc.mutate(slug, |ledger, now| match &self.kind {
            PublishKind::Fix(id) => ledger.item_mut(id).is_some_and(|i| {
                let changed = f(i);
                if changed {
                    i.updated_at_ms = now;
                }
                changed
            }),
        });
    }

    /// Put `receipt` on the card and read it back from the ledger: only a
    /// record the ledger holds counts.
    fn keep_receipt(&self, svc: &DoppelService, slug: &str, receipt: &PushReceipt) -> bool {
        self.update(svc, slug, |item| {
            let changed = item.fix_push_receipt.as_ref() != Some(receipt);
            item.fix_push_receipt = Some(receipt.clone());
            changed
        });
        Self::load(svc, slug, &self.kind).is_some_and(|now| now.receipt.as_ref() == Some(receipt))
    }
}

/// One publish at a time per card: a turn's end and the developer's answer
/// can arrive together.
static LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn lock_for(slug: &str, target: &str) -> Arc<tokio::sync::Mutex<()>> {
    let key = format!("{slug}\0{target}");
    LOCKS
        .lock()
        .map(|mut locks| locks.entry(key).or_default().clone())
        .unwrap_or_default()
}

// ---- triggers -------------------------------------------------------------

/// The fix of card `item_id` finished a turn: publish it. Returns at once.
pub(super) fn after_turn<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    slug: &str,
    item_id: &str,
) {
    let (app, svc, slug, item_id) = (
        app.clone(),
        svc.clone(),
        slug.to_string(),
        item_id.to_string(),
    );
    tauri::async_runtime::spawn(async move {
        publish_and_tell(&app, &svc, &slug, PublishKind::Fix(item_id)).await;
    });
}

pub(super) async fn publish_and_tell<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    slug: &str,
    kind: PublishKind,
) {
    let PublishKind::Fix(id) = &kind;
    // Read when the push would leave raum, not when the turn ended: what
    // changed in between holds it.
    let handled = || {
        let state = app.state::<crate::state::AppHandleState>();
        let store = state.config_store.lock();
        store.is_ok_and(|store| unasked_now(&store, svc, slug, id))
    };
    let outcome = publish(svc, &AppEnv, slug, &kind, &handled).await;
    info!(project = slug, ?kind, ?outcome, "doppel: publish");
    super::notify(app, slug);
}

/// Whether raum pushes the fix of card `item_id` in `slug` without asking,
/// on everything as read now: [`unasked`] on the settings in force and the
/// ledger, and the shared decision on the push ([`policy_hold`]).
pub(crate) fn unasked_now(
    store: &ConfigStore,
    svc: &DoppelService,
    slug: &str,
    item_id: &str,
) -> bool {
    settled_config(store, slug).is_some_and(|cfg| unasked(&cfg, &svc.ledger(slug), item_id))
        && policy_hold(store, svc, slug, item_id, Action::Push).is_none()
}

/// Why the shared decision (`raum_core::doppel::policy::decide`) holds
/// `action`, a push or a merge, on the fix of card `item_id` in `slug`, on
/// everything as read now (`policy::read_in`): each settings file and every
/// key in it that decides this, the ledger, the card's stage, where it came
/// from, what the developer said of it and who pushed it. `None` when doppel
/// may take it on its own. Asked beside [`unasked`] and [`merge_decision`],
/// never instead of them.
pub(crate) fn policy_hold(
    store: &ConfigStore,
    svc: &DoppelService,
    slug: &str,
    item_id: &str,
    action: Action,
) -> Option<String> {
    let now = super::policy::read_in(store, svc, slug, false);
    let Some(item) = now.card(item_id) else {
        return Some("the card is gone".to_string());
    };
    // The worker is the one the fix ran on: raum records where a fix goes
    // only for one that ran where it could not push (`dispatch.rs`).
    let ctx = now.context();
    let ctx = Context {
        live: Live {
            isolated_worker: item.fix_destination.is_some(),
            ..ctx.live
        },
        ..ctx
    };
    let subject = super::policy::subject_for(action, item);
    raum_core::doppel::policy::decide(action, &subject, &ctx).refusal()
}

/// The settings in force for `slug` (as `config_for_project` resolves
/// them, from one read of each file), or `None` while the project is gone
/// or its committed `.raum.toml` is there but cannot be read: what that
/// file may have lowered is not known, so the fix asks first.
fn settled_config(store: &ConfigStore, slug: &str) -> Option<DoppelConfig> {
    let project = store.read_project(slug).ok().flatten()?;
    let repo = current_overlay(store, &project.root_path).ok()?;
    let global = store.read_config().map(|c| c.doppel).unwrap_or_default();
    Some(resolve_doppel_config(&global, project.doppel.as_ref(), repo.as_ref()).0)
}

/// A committed `.raum.toml` is there but cannot be read or parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UnreadableOverlay;

/// The committed `[doppel]` of `.raum.toml` at `root`, read now: `None`
/// when the file is absent, [`UnreadableOverlay`] when it is there but
/// cannot be read or parsed (`ConfigStore::read_raum_toml` reads that as
/// absent). What such a file may have lowered is unknown, so what doppel
/// would do on its own past it waits.
pub(crate) fn current_overlay(
    store: &ConfigStore,
    root: &Path,
) -> Result<Option<DoppelOverlay>, UnreadableOverlay> {
    let present = std::fs::symlink_metadata(root.join(".raum.toml")).is_ok();
    match store.read_raum_toml(root) {
        Ok(Some(toml)) => Ok(toml.doppel),
        Ok(None) if !present => Ok(None),
        Ok(None) | Err(_) => Err(UnreadableOverlay),
    }
}

/// Whether raum pushes the fix of card `item_id` without asking: the
/// developer let doppel handle its stage of their work, doppel is on and
/// not paused here, and nothing about the card asks first — it was not
/// written outside the project, its investigation read no web pages, and
/// the developer did not say no to pushing its last fix. What the fix
/// changes is checked by [`publish`] ([`rules::asks_first`]).
pub(crate) fn unasked(cfg: &DoppelConfig, ledger: &Ledger, item_id: &str) -> bool {
    let Some(item) = ledger.items.iter().find(|i| i.id == item_id) else {
        return false;
    };
    cfg.enabled
        && !cfg.paused
        && !ledger.paused
        && cfg.pushes_for(item.work_stage())
        && !item.outside_input
        && !item.research_is_outside()
        && !item.fix_declined
}

// ---- merging its own fix -----------------------------------------------------

/// The most lines (added and removed) a fix doppel merges on its own.
pub(crate) const SMALL_FIX_LINES: u64 = 200;
/// The most of its own fixes doppel merges in one project in a day.
pub(crate) const OWN_MERGES_PER_DAY: usize = 3;

/// The pull request of one of doppel's own fixes, as selected for a merge:
/// what GitHub is asked to merge, and what the final check right before
/// that call must find unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MergeTarget {
    /// The card whose fix it is.
    pub item_id: String,
    pub number: u64,
    pub url: String,
    /// The commit it is merged at, exactly.
    pub head: String,
}

impl MergeTarget {
    /// The pull request of `item`'s fix as last polled.
    fn of(item: &DoppelItem) -> Option<Self> {
        let pr = item.pr.as_ref()?;
        Some(Self {
            item_id: item.id.clone(),
            number: pr.number,
            url: pr.url.clone(),
            head: pr.head_sha.clone().unwrap_or_default(),
        })
    }
}

/// doppel may merge exactly this pull request at exactly this head now.
/// Only [`merge_decision`] makes one, once every guard held for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MergeApproval {
    target: MergeTarget,
}

impl MergeApproval {
    /// What it approves.
    pub(crate) fn target(&self) -> &MergeTarget {
        &self.target
    }
}

/// Whether doppel may merge `target`, the pull request of one of its own
/// fixes, now (README hard rule): an approval of exactly that target, or
/// why not. The card is still there and its pull request is still `target`
/// (no other took its place); the fix is pushed unasked ([`unasked`]) in a
/// stage the developer said to merge (`DoppelConfig::merges_for`); nobody
/// took it over; the pull request is open and green and its head is still
/// the commit raum pushed; raum's receipt shows it pushed exactly that
/// commit automatically and opened exactly that pull request
/// ([`automatic_push_refusal`]); it is small and changes nothing that always
/// asks ([`rules::asks_first`]); the day's cap is not reached; and nothing
/// is red on the default branch or in a deploy.
pub(crate) fn merge_decision(
    cfg: &DoppelConfig,
    ledger: &Ledger,
    target: &MergeTarget,
    now_ms: u64,
) -> Result<MergeApproval, &'static str> {
    let Some(item) = ledger.items.iter().find(|i| i.id == target.item_id) else {
        return Err("the fix is gone");
    };
    if !unasked(cfg, ledger, &item.id) || !cfg.merges_for(item.work_stage()) {
        return Err("not a stage the developer said to merge");
    }
    if item.fix_taken_over || item.fix_handed_over {
        return Err("the fix is the developer's");
    }
    let Some(pr) = &item.pr else {
        return Err("no pull request");
    };
    if pr.number != target.number || pr.url != target.url {
        return Err("another pull request took its place");
    }
    if pr.state != "open" || pr.checks != "green" {
        return Err("not open and green");
    }
    let head = Some(target.head.as_str()).filter(|h| !h.is_empty());
    if head.is_none() || pr.head_sha.as_deref() != head || item.fix_pushed.as_deref() != head {
        return Err("its head is not the commit raum pushed");
    }
    if let Some(why) = automatic_push_refusal(item, target) {
        return Err(why);
    }
    match (pr.additions, pr.deletions) {
        (Some(added), Some(removed)) if added + removed <= SMALL_FIX_LINES => {}
        _ => return Err("not small"),
    }
    if pr.files.is_empty() || rules::asks_first(&pr.files).is_some() {
        return Err("it changes what always asks");
    }
    if ledger.fixes_merged_since(now_ms.saturating_sub(DAY_MS)) >= OWN_MERGES_PER_DAY {
        return Err("the day's merges are used");
    }
    if red_on_default(ledger) {
        return Err("something is red on the default branch or in a deploy");
    }
    Ok(MergeApproval {
        target: target.clone(),
    })
}

/// Why raum's receipt does not prove that it pushed `target`'s head of
/// `item`'s fix on its own and opened exactly `target`: no receipt (pushed
/// before receipts), one under the developer's Allow or of unknown
/// authority, one for another commit, card or destination, a push the
/// remote never showed, another pull request, or a pull request outside the
/// repository raum pushed to. `None` when it proves it.
fn automatic_push_refusal(item: &DoppelItem, target: &MergeTarget) -> Option<&'static str> {
    let Some(receipt) = &item.fix_push_receipt else {
        return Some("raum has no record of how it pushed it");
    };
    if receipt.authority != PushAuthority::Automatic {
        return Some("raum did not push it on its own");
    }
    let Some(dest) = &item.fix_destination else {
        return Some("where the fix goes is not recorded");
    };
    if !receipt.confirmed || !receipt.is_for(&item.id, dest, &target.head) {
        return Some("raum's record is of another push");
    }
    if receipt.pull_request != Some(target.number) {
        return Some("raum's record names another pull request");
    }
    // Never empty when it names one: a remote GitHub does not name matches
    // no pull request.
    if pr_repository(&target.url, target.number).as_deref() != Some(receipt.repository.as_str()) {
        return Some("the pull request is not where raum pushed");
    }
    None
}

/// Why doppel does not merge the pull request of fix `item_id` as it stands
/// now ([`merge_decision`] on it), or `None` when it would: what selects a
/// merge. A card that is gone or has no pull request is never merged.
pub(crate) fn merge_refusal(
    cfg: &DoppelConfig,
    ledger: &Ledger,
    item_id: &str,
    now_ms: u64,
) -> Option<&'static str> {
    let Some(item) = ledger.items.iter().find(|i| i.id == item_id) else {
        return Some("the fix is gone");
    };
    let Some(target) = MergeTarget::of(item) else {
        return Some("no pull request");
    };
    merge_decision(cfg, ledger, &target, now_ms).err()
}

/// `host/owner/repo` of a remote URL, lowercase, as GitHub names the
/// repository; empty when it names none (a local path).
fn repository_of(url: &str) -> String {
    let Some(remote) = crate::commands::github::gh::parse_remote_url(url) else {
        return String::new();
    };
    let named = format!("{}/{}/{}", remote.host, remote.owner, remote.repo);
    named.to_ascii_lowercase()
}

/// `host/owner/repo` of pull request `number` from its URL
/// (`https://host/owner/repo/pull/<number>`), lowercase; `None` when `url`
/// is not that pull request's.
fn pr_repository(url: &str, number: u64) -> Option<String> {
    let rest = url.trim().strip_prefix("https://")?;
    let parts: Vec<&str> = rest.split('/').collect();
    let [host, owner, repo, "pull", n] = parts.as_slice() else {
        return None;
    };
    let named = [host, owner, repo].iter().all(|part| !part.is_empty());
    (named && n.parse::<u64>().ok() == Some(number))
        .then(|| format!("{host}/{owner}/{repo}").to_ascii_lowercase())
}

/// At most this many Dependabot updates doppel merges in a project a day.
pub(crate) const UPDATE_MERGES_PER_DAY: usize = 10;

/// Why doppel may not merge a Dependabot update in this project now, on
/// top of the update's own checks (`watch::can_auto_merge`): the day's
/// cap is reached, or something is red on the default branch or in a
/// deploy. `None` when nothing holds it.
pub(crate) fn update_merge_refusal(ledger: &Ledger, now_ms: u64) -> Option<&'static str> {
    if ledger.updates_merged_since(now_ms.saturating_sub(DAY_MS)) >= UPDATE_MERGES_PER_DAY {
        return Some("the day's merges are used");
    }
    if red_on_default(ledger) {
        return Some("something is red on the default branch or in a deploy");
    }
    None
}

/// A failing check on the default branch or a failed deploy is on record:
/// no merge lands on top of it.
fn red_on_default(ledger: &Ledger) -> bool {
    ledger.facts.keys().any(|key| {
        key.strip_prefix(WATCH_CI)
            .or_else(|| key.strip_prefix(WATCH_DEPLOYMENTS))
            .is_some_and(|rest| rest.starts_with(':'))
    })
}

/// How far back doppel looks for a revert of one of its merges.
pub(crate) const REVERT_LOOKBACK_MS: u64 = 7 * DAY_MS;

/// Whether commit `message` on the default branch reverts the merge of
/// pull request `number` titled `title`: `git revert` and GitHub's Revert
/// button write `Revert "<title> (#n)"` or `Revert "<title>"`, GitHub's
/// body says `Reverts owner/repo#n`, and `git revert` of a merge commit
/// writes `Revert "Merge pull request #n from …"`.
pub(crate) fn reverts(message: &str, number: u64, title: &str) -> bool {
    let merge_commit = format!("Merge pull request #{number} from ");
    let quoted = message.lines().any(|line| {
        line.trim().strip_prefix("Revert \"").is_some_and(|rest| {
            (!title.trim().is_empty() && rest.starts_with(title.trim()))
                || rest.starts_with(&merge_commit)
        })
    });
    let named = message.lines().any(|line| {
        line.trim()
            .strip_prefix("Reverts ")
            .and_then(|rest| rest.rsplit_once('#'))
            .is_some_and(|(repo, n)| !repo.contains(' ') && n.parse() == Ok(number))
    });
    quoted || named
}

/// The pull requests of `ledger`'s fixes doppel would merge now
/// ([`merge_refusal`]), as selected: each is decided again, bound to exactly
/// that target, right before GitHub is asked ([`merge_decision`]).
pub(crate) fn mergeable_fixes(
    cfg: &DoppelConfig,
    ledger: &Ledger,
    now_ms: u64,
) -> Vec<MergeTarget> {
    ledger
        .items
        .iter()
        .filter(|i| i.pr.as_ref().is_some_and(|pr| pr.state == "open"))
        .filter(|i| merge_refusal(cfg, ledger, &i.id, now_ms).is_none())
        .filter_map(MergeTarget::of)
        .collect()
}

// ---- the publisher --------------------------------------------------------

/// Publish the fix of card `item_id`, asking first. See [`publish`].
#[cfg(test)]
pub(crate) async fn publish_fix(svc: &DoppelService, slug: &str, item_id: &str) -> PublishOutcome {
    publish(
        svc,
        &AppEnv,
        slug,
        &PublishKind::Fix(item_id.to_string()),
        &|| false,
    )
    .await
}

/// Why an automatic push stopped at the last moment: [`publish`] asks
/// instead.
const WITHHELD: &str = "no longer pushed without asking";

/// The notes of a push's attempt: the remote showed its commit after it; it
/// was not made, as its record could not be kept; an earlier one adopted.
const SHOWN: &str = "the remote shows the commit";
const NOT_RECORDED: &str = "not pushed: its record could not be kept";
const ADOPTED: &str = "the remote shows exactly the commit raum recorded it was pushing";

/// Publish a fix, all code: what there is to push and where, then either
/// the push, when `handled` says so ([`unasked_now`]) and the fix changes
/// nothing that asks first, or the question, whose Allow pushes
/// ([`answer`]). `handled` is read once everything else is known, and
/// again right before the push leaves raum and before its pull request is
/// opened; a no then leaves the commit where it is and asks. See
/// [`PublishOutcome`].
pub(crate) async fn publish(
    svc: &DoppelService,
    env: &impl PublishEnv,
    slug: &str,
    kind: &PublishKind,
    handled: &(dyn Fn() -> bool + Sync),
) -> PublishOutcome {
    let lock = lock_for(slug, &kind.target());
    let _one = lock.lock().await;
    let Some(subject) = Subject::load(svc, slug, kind) else {
        return PublishOutcome::Skipped("the card is gone");
    };
    let (Some(dest), Some(worktree)) = (subject.destination.clone(), subject.worktree.clone())
    else {
        return PublishOutcome::Skipped("not a fix raum publishes");
    };
    if subject.handed_over {
        return PublishOutcome::Skipped("left to the developer");
    }
    if !subject.live {
        return PublishOutcome::Skipped("the card is closed");
    }
    // 1. What there is to push.
    let Some(common) = git_common_dir(&worktree) else {
        return PublishOutcome::Skipped("the fix's worktree is gone");
    };
    let Some(head) = rev_parse(&worktree, "HEAD") else {
        return PublishOutcome::Skipped("the fix's worktree has no commit");
    };
    let base = base_commit(&common, &dest.base);
    if base
        .as_deref()
        .is_some_and(|base| is_ancestor(&common, &head, base))
    {
        return PublishOutcome::NothingToPush;
    }
    if subject.pushed.as_deref() == Some(head.as_str()) {
        return PublishOutcome::Skipped("already pushed");
    }
    // One question per fix: once its pull request is open, what lands on
    // the branch is the pull request's.
    if subject.pushed.is_some() {
        return PublishOutcome::Skipped("its pull request is open");
    }
    // Nowhere to push, or only to the branch the pull request targets.
    if dest.url.trim().is_empty() {
        return hand_over(svc, slug, &subject, rules::NO_REMOTE);
    }
    if dest.branch.trim().is_empty() || dest.branch == dest.base {
        return hand_over(svc, slug, &subject, rules::DEFAULT_BRANCH);
    }
    // Taken over: from the delivery records, never the prompt's text.
    if subject.taken_over {
        return hand_over(svc, slug, &subject, rules::TAKEN_OVER);
    }
    let Some(base) = base else {
        return hand_over(svc, slug, &subject, rules::UNKNOWN_CHANGE);
    };
    let Some(merge_base) = merge_base(&common, &head, &base) else {
        return hand_over(svc, slug, &subject, rules::UNKNOWN_CHANGE);
    };
    let Some(changed) = changed_files(&common, &merge_base, &head) else {
        return hand_over(svc, slug, &subject, rules::UNKNOWN_CHANGE);
    };
    if handled() && rules::asks_first(&changed).is_none() {
        let opened = push_and_open(
            svc,
            env,
            slug,
            &subject,
            &dest,
            &common,
            &head,
            &merge_base,
            PushAuthority::Automatic,
            handled,
        )
        .await;
        // Held at the last moment: the commit stays, and the developer is
        // asked about it.
        if opened != PublishOutcome::Skipped(WITHHELD) {
            return opened;
        }
    }
    ask(svc, slug, &subject, &dest, &worktree, &head, &changed)
}

/// The files `merge_base..head` changes; `None` when git cannot say.
fn changed_files(common: &str, merge_base: &str, head: &str) -> Option<Vec<String>> {
    let range = format!("{merge_base}..{head}");
    let names = git_at(
        common,
        &["diff", "--name-only", "--no-renames", "-z", &range],
    )
    .filter(|out| out.status.success())?;
    Some(
        String::from_utf8_lossy(&names.stdout)
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// Ask whether to push `head` (dropping the older questions of the same
/// card), once.
fn ask(
    svc: &DoppelService,
    slug: &str,
    subject: &Subject,
    dest: &Destination,
    worktree: &str,
    head: &str,
    changed: &[String],
) -> PublishOutcome {
    let now = now_ms();
    let store = svc.store();
    let target = subject.target();
    let held_subject = hold::subject(&target, head);
    for older in store.duties(slug, DutyFilter::Live) {
        if older.kind == DutyKind::Publish
            && older.subject != held_subject
            && hold::target(&older.subject) == Some(target.as_str())
        {
            let _ = store.update_duty(slug, &older.id, now, |d| {
                if !d.state.is_live() {
                    return false;
                }
                *d = hold::dropped(d, hold::REPLACED);
                true
            });
        }
    }
    let new = hold::new_hold(
        &target,
        subject.item_id.as_deref(),
        &subject.title,
        dest,
        worktree,
        head,
        changed,
        now,
    );
    match store.open_duty(slug, new, now) {
        Ok(Opened::New(duty)) => {
            let why = rules::asks_first(changed);
            let text = rules::push_question(
                &subject.title,
                &dest.branch,
                head,
                changed.len(),
                why.as_deref(),
            );
            svc.post_tell(
                slug,
                &Tell {
                    duty_id: duty.id,
                    item_id: subject.item_id.clone(),
                    text,
                    urgent: false,
                },
            );
            PublishOutcome::Asked(head.to_string())
        }
        Ok(Opened::Existing(_)) => PublishOutcome::Asked(head.to_string()),
        Ok(Opened::Refused(why)) => {
            warn!(
                project = slug,
                target, why, "doppel: push question not opened"
            );
            PublishOutcome::Skipped("the push question could not be recorded")
        }
        Err(e) => {
            warn!(project = slug, target, error = %e, "doppel: push question not opened");
            PublishOutcome::Skipped("the push question could not be recorded")
        }
    }
}

/// After the developer's Allow (`authority` [`PushAuthority::Owner`]) or
/// where the setup handles the fix's stage ([`PushAuthority::Automatic`]),
/// for exactly `sha`: push it to `dest` unless it is there, then open the
/// pull request (or find the open one), and say so once. The push is on
/// record before it leaves raum and confirmed before the pull request is
/// asked for; a publication a quit cut off resumes under the narrower of
/// the authority on record and `authority`, and a commit found on the remote
/// with no record of raum pushing it has [`PushAuthority::Unknown`].
/// `still`: whether the setup still lets it go without asking, read right
/// before the push leaves raum and before the pull request is opened, for
/// an automatic one only; a no is `Skipped(WITHHELD)`, and nothing more
/// leaves raum.
///
/// The push is one attempt per card, branch and commit, whoever asks
/// (`delegation::publication`), launched once `still` let it go, right
/// before the push leaves raum, and settled by what the remote showed. An
/// earlier attempt of it that may have reached the remote is never pushed
/// again on doppel's own: adopted when the remote shows exactly the commit
/// raum recorded it was about to push, else `Skipped(WITHHELD)`, and the
/// developer decides.
#[allow(clippy::too_many_arguments)]
async fn push_and_open(
    svc: &DoppelService,
    env: &impl PublishEnv,
    slug: &str,
    subject: &Subject,
    dest: &Destination,
    common: &str,
    sha: &str,
    merge_base: &str,
    authority: PushAuthority,
    still: &(dyn Fn() -> bool + Sync),
) -> PublishOutcome {
    let item_id = subject.target();
    let owner = authority == PushAuthority::Owner;
    let prior = subject
        .receipt
        .as_ref()
        .filter(|r| r.is_for(&item_id, dest, sha))
        .map(|r| r.authority);
    let authority = prior.map_or(authority, |prior| prior.min(authority));
    let receipt = |authority: PushAuthority, confirmed: bool| PushReceipt {
        authority,
        item_id: item_id.clone(),
        repository: repository_of(&dest.url),
        destination: dest.clone(),
        commit: sha.to_string(),
        confirmed,
        pull_request: None,
        at_ms: now_ms(),
    };
    let repository = publication::checkout_of(common);
    let now = now_ms();
    let claimed = publication::claim_push(
        svc.store(),
        slug,
        repository.clone(),
        &item_id,
        dest,
        sha,
        owner,
        now,
    );
    let mut claim = match claimed {
        Publication::Start(claim) => Some(*claim),
        // Pushed before: the remote shows it, or nothing is pushed again.
        Publication::Done => None,
        Publication::Unproven(attempt) => {
            if prior.is_none() || !remote_shows(common, dest, sha) {
                info!(project = slug, item = %item_id, "doppel: an earlier push of it shows nothing");
                return PublishOutcome::Skipped(WITHHELD);
            }
            publication::adopt(svc.store(), slug, &attempt, ADOPTED, now);
            None
        }
        Publication::Refused(why) => {
            info!(project = slug, item = %item_id, ?why, "doppel: push not claimed");
            return PublishOutcome::Skipped(WITHHELD);
        }
    };
    let evidence = Evidence {
        branch: Some(dest.branch.clone()),
        commit: Some(sha.to_string()),
        ..Evidence::default()
    };
    // The developer's Allow, on record or now, is theirs: only what goes on
    // its own is read again.
    let mut held = false;
    let pushed = push(common, dest, sha, || {
        held = authority == PushAuthority::Automatic && !still();
        let launched = !held
            && claim
                .as_mut()
                .is_some_and(|claim| publication::launch(claim, &repository, &evidence, now_ms()));
        // Nothing launched (pushed before, or the developer holds it): not
        // pushed again.
        held |= !launched;
        launched && subject.keep_receipt(svc, slug, &receipt(authority, false))
    });
    let found = match pushed {
        Ok(Pushed::Unrecorded) => {
            publication::finish(claim.take(), AttemptState::Failed, NOT_RECORDED, now_ms());
            let why = if held {
                WITHHELD
            } else {
                "the push could not be recorded"
            };
            return PublishOutcome::Skipped(why);
        }
        Ok(found) => {
            publication::finish(claim.take(), AttemptState::Verified, SHOWN, now_ms());
            found
        }
        // Once launched, whether it reached the remote is not known: only
        // the developer pushes it again.
        Err(reason) => {
            publication::finish(claim.take(), AttemptState::Uncertain, &reason, now_ms());
            return hand_over(svc, slug, subject, &reason);
        }
    };
    // On the remote now: on record, under the authority raum can show for it.
    let authority = match (found, prior) {
        (Pushed::Found, None) => PushAuthority::Unknown,
        _ => authority,
    };
    if !subject.keep_receipt(svc, slug, &receipt(authority, true)) {
        return PublishOutcome::Skipped("the push could not be recorded");
    }
    // The pull request is asked of GitHub on its own only if that is still
    // so; the commit on the remote stays on record either way.
    if authority == PushAuthority::Automatic && !still() {
        return PublishOutcome::Skipped(WITHHELD);
    }
    let commits = git_at(
        common,
        &["log", "--format=%B", &format!("{merge_base}..{sha}")],
    )
    .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
    .unwrap_or_default();
    let body = rules::pr_body(
        &subject.why,
        &subject.also,
        &subject.evidence,
        &commits,
        sha,
    );
    let number = match env.pull_request(common, dest, &subject.title, &body).await {
        Ok(number) => number,
        Err(e) => {
            let reason = format!(
                "raum pushed commit {} but could not open the pull request ({}).",
                short_sha(sha),
                first_line(&e)
            );
            return hand_over(svc, slug, subject, &reason);
        }
    };
    let mut first = false;
    subject.update(svc, slug, |item| {
        first = item.fix_pushed.as_deref() != Some(sha);
        item.fix_pushed = Some(sha.to_string());
        let mut changed = first;
        // Bound to the pull request it went into, on the record of exactly
        // this push only.
        let unbound = item
            .fix_push_receipt
            .as_mut()
            .filter(|r| r.is_for(&item_id, dest, sha) && r.pull_request != Some(number));
        if let Some(receipt) = unbound {
            receipt.pull_request = Some(number);
            receipt.at_ms = now_ms();
            changed = true;
        }
        changed
    });
    if first {
        let text = format!(
            "raum pushed {} to `{}` and opened pull request #{number}.",
            short_sha(sha),
            dest.branch
        );
        svc.post(slug, ThreadRole::Event, &text, subject.item_id.as_deref());
    }
    PublishOutcome::Opened(number)
}

/// What [`push`] came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pushed {
    /// raum's push put the commit on the remote branch now.
    Now,
    /// The commit was there already: a push a quit cut off, or someone
    /// else's.
    Found,
    /// Nothing was pushed: raum could not record that it was about to.
    Unrecorded,
}

/// Push exactly `sha` to the recorded destination, never forced, without
/// hooks. Checks the remote branch before and after: before, it must not
/// exist (or already be `sha`, a push raum's quit cut off): a fix's branch
/// exists nowhere else until raum pushes it, so any other commit there was
/// pushed by someone else, and raum does not push over it. After, it must be
/// `sha`. `record` runs right before the push leaves raum and must say the
/// push is on record, or nothing is pushed. `Err`: why nothing (more) is
/// pushed.
fn push(
    common: &str,
    dest: &Destination,
    sha: &str,
    record: impl FnOnce() -> bool,
) -> Result<Pushed, String> {
    if dest.branch.trim().is_empty() || dest.branch == dest.base {
        return Err(rules::DEFAULT_BRANCH.to_string());
    }
    let refname = format!("refs/heads/{}", dest.branch);
    match ls_remote(common, &dest.url, &refname)?.as_deref() {
        Some(remote) if remote == sha => return Ok(Pushed::Found),
        Some(_) => return Err(rules::ON_THE_REMOTE.to_string()),
        None => {}
    }
    if !record() {
        return Ok(Pushed::Unrecorded);
    }
    let spec = format!("{sha}:{refname}");
    let out = git_at(
        common,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "push",
            "--porcelain",
            "--no-verify",
            &dest.url,
            &spec,
        ],
    )
    .ok_or_else(|| "raum could not run git to push it.".to_string())?;
    if !out.status.success() {
        return Err(format!(
            "raum could not push it ({}).",
            first_line(&String::from_utf8_lossy(&out.stderr))
        ));
    }
    match ls_remote(common, &dest.url, &refname)? {
        Some(after) if after == sha => Ok(Pushed::Now),
        _ => Err("raum pushed it, but the remote branch does not show it.".to_string()),
    }
}

/// The remote shows exactly `sha` on `dest`'s branch now.
fn remote_shows(common: &str, dest: &Destination, sha: &str) -> bool {
    let refname = format!("refs/heads/{}", dest.branch);
    matches!(ls_remote(common, &dest.url, &refname), Ok(Some(remote)) if remote == sha)
}

/// The commit `refname` points at on `url`; `None` when it does not exist.
fn ls_remote(common: &str, url: &str, refname: &str) -> Result<Option<String>, String> {
    let out = git_at(common, &["ls-remote", "--", url, refname])
        .filter(|o| o.status.success())
        .ok_or_else(|| "raum could not reach the remote to push it.".to_string())?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|line| {
            let (sha, name) = line.split_once('\t')?;
            (name == refname).then(|| sha.to_string())
        }))
}

// ---- the answer -------------------------------------------------------------

/// The developer's answer to doppel's push question. The commit and the
/// destination come from the duty, never from the caller.
#[tauri::command]
pub async fn doppel_publish_answer<R: Runtime>(
    app: AppHandle<R>,
    project_slug: String,
    duty_id: String,
    allow: bool,
) -> Result<String, String> {
    let svc = app.state::<DoppelService>().inner().clone();
    let env = AppEnv;
    let said = answer(&svc, &env, &project_slug, &duty_id, allow).await;
    super::notify(&app, &project_slug);
    said
}

/// [`doppel_publish_answer`] without the app. Returns the sentence the hint
/// line shows.
pub(crate) async fn answer(
    svc: &DoppelService,
    env: &impl PublishEnv,
    slug: &str,
    duty_id: &str,
    allow: bool,
) -> Result<String, String> {
    let duty = svc
        .store()
        .duties(slug, DutyFilter::All)
        .into_iter()
        .find(|d| d.id == duty_id)
        .ok_or_else(|| "That question is gone.".to_string())?;
    if duty.kind != DutyKind::Publish {
        return Err("That is not a push raum asked about.".to_string());
    }
    if !duty.state.is_live() {
        return Err("This is already settled.".to_string());
    }
    let kind = hold::target(&duty.subject).map(PublishKind::from_target);
    let (Some(sha), Some(dest), Some(kind)) = (
        hold::sha(&duty).map(str::to_string),
        hold::destination(&duty),
        kind,
    ) else {
        return Err("This question is missing what it was about.".to_string());
    };
    // A fix's push question names its card.
    let PublishKind::Fix(id) = &kind;
    if duty.item_id.as_deref() != Some(id.as_str()) {
        return Err("This question is missing what it was about.".to_string());
    }
    let lock = lock_for(slug, &kind.target());
    let _one = lock.lock().await;
    let verdict = if allow {
        "publish_allowed"
    } else {
        "publish_declined"
    };
    let subject = Subject::load(svc, slug, &kind);
    super::learning::clicked_on_card(svc, slug, id, verdict);
    let settle = |state: DutyState, result: &str| {
        let _ = svc.store().update_duty(slug, duty_id, now_ms(), |d| {
            if !d.state.is_live() {
                return false;
            }
            d.state = state;
            d.result = Some(result.to_string());
            true
        });
    };
    if !allow {
        let worktree = duty.anchor.worktree.as_deref().unwrap_or_default();
        let result = hold::declined(&sha, &dest.branch, worktree);
        settle(DutyState::Dropped, &result);
        svc.post(slug, ThreadRole::Event, &result, Some(id));
        svc.mutate(slug, |ledger, now| {
            ledger.item_mut(id).is_some_and(|i| {
                if i.status.is_live() {
                    i.status = ItemStatus::Open;
                    i.claimed_by_look = false;
                }
                i.note = Some(result.clone());
                i.fix_declined = true;
                i.updated_at_ms = now;
                true
            })
        });
        return Ok(result);
    }
    let item_id = subject.as_ref().and_then(|s| s.item_id.clone());
    let not_pushed = |why: &str| -> Result<String, String> {
        let result = format!("Not pushed: {why}");
        settle(DutyState::Dropped, &result);
        svc.post(slug, ThreadRole::Event, &result, item_id.as_deref());
        Ok(result)
    };
    let Some(subject) = subject else {
        return not_pushed("the card is gone.");
    };
    if subject.destination.as_ref() != Some(&dest) {
        return not_pushed("where the fix goes changed after you were asked.");
    }
    let Some(common) = subject.worktree.as_deref().and_then(git_common_dir) else {
        return not_pushed("the fix's worktree is gone.");
    };
    let Some(merge_base) =
        base_commit(&common, &dest.base).and_then(|base| merge_base(&common, &sha, &base))
    else {
        return not_pushed("raum could not tell what the fix changes.");
    };
    // The developer's Allow is an approval of this push, never of a merge.
    let opened = push_and_open(
        svc,
        env,
        slug,
        &subject,
        &dest,
        &common,
        &sha,
        &merge_base,
        PushAuthority::Owner,
        &|| true,
    )
    .await;
    match opened {
        PublishOutcome::Opened(number) => {
            let result = hold::pushed(&sha, number);
            settle(DutyState::Done, &result);
            Ok(result)
        }
        PublishOutcome::HandedOver(reason) => {
            settle(DutyState::Dropped, &reason);
            Ok(reason)
        }
        other => {
            warn!(project = slug, ?other, "doppel: publish answer");
            Err("Nothing was pushed.".to_string())
        }
    }
}

// ---- helpers ----------------------------------------------------------------

/// Leave the fix to the developer and say why, once, on the card.
fn hand_over(svc: &DoppelService, slug: &str, subject: &Subject, reason: &str) -> PublishOutcome {
    if first_hand_over(svc, slug, subject) {
        let worktree = subject.worktree.as_deref().unwrap_or_default();
        let text = rules::handed_over(&subject.branch, worktree, reason);
        svc.post(slug, ThreadRole::Event, &text, subject.item_id.as_deref());
    }
    PublishOutcome::HandedOver(reason.to_string())
}

/// Mark it handed over; whether it was not already.
fn first_hand_over(svc: &DoppelService, slug: &str, subject: &Subject) -> bool {
    let mut first = false;
    subject.update(svc, slug, |item| {
        first = !item.fix_handed_over;
        item.fix_handed_over = true;
        first
    });
    first
}

fn first_line(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("no reason given");
    raum_core::doppel::redact_text(line.trim_end_matches('.'))
}

/// `git <args>` with the repository's shared git directory, never the fix's
/// worktree (whose own config the fix could have written).
fn git_at(common: &str, args: &[&str]) -> Option<Output> {
    crate::git::git_bare()
        .arg(format!("--git-dir={common}"))
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .ok()
}

/// The commit `rev` names in the worktree at `path`.
fn rev_parse(path: &str, rev: &str) -> Option<String> {
    let out = crate::git::git_cmd(path)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ])
        .output()
        .ok()?;
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !sha.is_empty()).then_some(sha)
}

/// The commit of the base branch: the local one, else `origin`'s.
fn base_commit(common: &str, base: &str) -> Option<String> {
    [
        format!("refs/heads/{base}"),
        format!("refs/remotes/origin/{base}"),
    ]
    .iter()
    .find_map(|r| {
        let out = git_at(
            common,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{r}^{{commit}}"),
            ],
        )?;
        let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !sha.is_empty()).then_some(sha)
    })
}

fn merge_base(common: &str, a: &str, b: &str) -> Option<String> {
    let out = git_at(common, &["merge-base", a, b])?;
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !sha.is_empty()).then_some(sha)
}

/// `ancestor` is `descendant` or one of its ancestors.
fn is_ancestor(common: &str, ancestor: &str, descendant: &str) -> bool {
    git_at(
        common,
        &["merge-base", "--is-ancestor", ancestor, descendant],
    )
    .is_some_and(|out| out.status.success())
}

// ---- the app's environment --------------------------------------------------

/// `gh`, as the app has it.
pub(crate) struct AppEnv;

impl PublishEnv for AppEnv {
    fn pull_request(
        &self,
        common: &str,
        dest: &Destination,
        title: &str,
        body: &str,
    ) -> impl Future<Output = Result<u64, String>> + Send {
        let (common, dest, title, body) = (
            PathBuf::from(common),
            dest.clone(),
            title.to_string(),
            body.to_string(),
        );
        async move { gh_pull_request(&common, &dest, &title, &body).await }
    }
}

/// What merging one of doppel's own fixes needs of GitHub: merge pull
/// request `target` at exactly its head, asking `allowed` right before the
/// call (after any wait for a `gh` slot) and sending nothing when it says
/// no. The app's is [`AppEnv`]; tests give their own.
pub(crate) trait MergeEnv: Sync {
    fn merge_fix(
        &self,
        root: &Path,
        target: &MergeTarget,
        allowed: impl Fn() -> bool + Send + Sync,
    ) -> impl Future<Output = Result<DependabotMergeOutcome, String>> + Send;
}

impl MergeEnv for AppEnv {
    fn merge_fix(
        &self,
        root: &Path,
        target: &MergeTarget,
        allowed: impl Fn() -> bool + Send + Sync,
    ) -> impl Future<Output = Result<DependabotMergeOutcome, String>> + Send {
        let (number, url, head) = (target.number, &target.url, &target.head);
        crate::commands::github::merge_own_fix(root, number, url, head, allowed)
    }
}

/// The open pull request of the fix's branch, or a new one, through `gh`
/// with the repository named from the destination.
async fn gh_pull_request(
    cwd: &Path,
    dest: &Destination,
    title: &str,
    body: &str,
) -> Result<u64, String> {
    use crate::commands::github::gh;
    let repo = crate::commands::github::gh::parse_remote_url(&dest.url)
        .map(|r| format!("{}/{}/{}", r.host, r.owner, r.repo))
        .ok_or_else(|| "the remote is not one gh knows".to_string())?;
    let open = gh::run(
        cwd,
        &[
            "pr",
            "list",
            "--repo",
            &repo,
            "--head",
            &dest.branch,
            "--state",
            "open",
            "--json",
            "number",
            "--jq",
            ".[0].number",
        ],
    )
    .await?;
    if let Ok(number) = open.stdout.trim().parse::<u64>() {
        return Ok(number);
    }
    let created = gh::run(
        cwd,
        &[
            "pr",
            "create",
            "--repo",
            &repo,
            "--head",
            &dest.branch,
            "--base",
            &dest.base,
            "--title",
            title,
            "--body",
            body,
        ],
    )
    .await?;
    if !created.ok {
        return Err(first_line(&created.stderr));
    }
    pr_number(&created.stdout).ok_or_else(|| "gh did not say which pull request it opened".into())
}

/// The number at the end of the pull request URL `gh pr create` prints.
fn pr_number(stdout: &str) -> Option<u64> {
    stdout
        .lines()
        .rev()
        .find_map(|l| l.trim().rsplit_once("/pull/")?.1.parse().ok())
}

#[cfg(test)]
#[path = "publish_tests.rs"]
mod tests;
