//! raum's publisher: no fix pushes itself. A fix session runs in a sandbox
//! that can commit but never reach a remote. Once the fix's commit passed
//! the review gate (when it is on, as `gh pr create` would wait for it; a
//! reviewer's own commit on top counts as reviewed, as there), doppel asks
//! once whether to push it (a `publish` duty), and Allow
//! makes raum push exactly that commit to the destination recorded when the
//! fix started and open the pull request. Where the developer let doppel
//! push on its own (`[doppel] push = "auto"`, offered by `trust` after
//! their Allows), a reviewed commit is pushed without the question, except
//! a fix whose brief came from outside text, or one that changes CI,
//! publishing, what agents read, git hooks or doppel's own files
//! ([`rules::asks_first`]): those always ask. Every step is code; no model
//! takes part, and no model output can raise, answer or redirect the
//! question.
//!
//! Nothing pushes a fix's branch before that: the fix session cannot reach a
//! remote, and while a fix waits for its question the review gate runs only
//! read-only reviewers on it ([`awaits_push`]). Should the branch be on the
//! remote anyway, raum does not push over it.
//!
//! Triggered when the fix's session finishes a turn
//! (`DoppelService::on_turn_end`) and when a review of a doppel branch
//! finishes ([`after_review`], from the review gate). Every outcome is
//! posted once, and a retry of a commit already pushed does nothing.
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

use raum_core::config::Autonomy;
use raum_core::doppel::duty::publish as hold;
use raum_core::doppel::duty::{DutyKind, DutyState, Opened, Tell};
use raum_core::doppel::publish::{self as rules, Destination, short_sha};
use raum_core::doppel::{DutyFilter, ItemStatus, ThreadRole};
use tauri::{AppHandle, Manager, Runtime};
use tracing::{info, warn};

use super::DoppelService;
use super::service::now_ms;
use crate::commands::github::review_gate::{
    GateStatus, ReviewGate, covers, git_common_dir, service_handle,
};
use crate::state::AppHandleState;

/// What one publish attempt came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PublishOutcome {
    /// Pushed (or already on the remote) with this pull request open.
    Opened(u64),
    /// doppel asked whether to push this commit; it waits for the answer.
    Asked(String),
    /// This commit is being reviewed; the review's end calls back.
    Reviewing(String),
    /// Left to the developer, and why (said once on the card).
    HandedOver(String),
    /// The fix's branch has nothing its base does not have.
    NothingToPush,
    /// Not a fix raum publishes now, and why (for the log).
    Skipped(&'static str),
}

/// What the publisher needs from the rest of raum: the review gate and the
/// pull request. The app's is [`AppEnv`]; tests give their own.
pub(crate) trait PublishEnv: Send + Sync {
    /// `[doppel] push` in force for project `slug`.
    fn push_autonomy(&self, slug: &str) -> Autonomy;
    /// The review gate is switched on.
    fn gate_active(&self) -> bool;
    /// The newest review record of `branch` in the repository whose shared
    /// git directory is `common`, worktree `path`.
    fn review(&self, common: &str, path: &str, branch: &str) -> Option<ReviewGate>;
    /// Ask the review gate to review `head` in the worktree at `path`, as
    /// `gh pr create` there would.
    fn request_review(
        &self,
        path: &str,
        branch: &str,
        head: &str,
        base: &str,
    ) -> impl Future<Output = ()> + Send;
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
    outside_input: bool,
    why: String,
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
                    // Its own text, or an investigation that read web
                    // pages, which its fix brief carries (plan 70 A7).
                    outside_input: item.outside_input || item.research_is_outside(),
                    why: item.why.clone(),
                    evidence: item.evidence.clone(),
                })
            }
        }
    }

    /// The push question's subject target.
    fn target(&self) -> String {
        self.kind.target()
    }

    /// raum has yet to ask about it or push it: a fix that recorded where
    /// it goes, its card live, not pushed and not left to the developer.
    fn awaits_push(&self) -> bool {
        self.destination.is_some()
            && self.live
            && self.pushed.is_none()
            && !self.handed_over
            && !self.taken_over
    }

    /// Change the ledger's record of it; `f` says whether it changed.
    fn update(
        &self,
        svc: &DoppelService,
        slug: &str,
        f: impl FnOnce(&mut bool, &mut Option<String>) -> bool,
    ) {
        svc.mutate(slug, |ledger, now| match &self.kind {
            PublishKind::Fix(id) => ledger.item_mut(id).is_some_and(|i| {
                let changed = f(&mut i.fix_handed_over, &mut i.fix_pushed);
                if changed {
                    i.updated_at_ms = now;
                }
                changed
            }),
        });
    }
}

/// One publish at a time per card: a turn's end and a review's end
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

/// A review of a doppel branch finished (or could not start): publish the
/// fix it was for. From the review gate; returns at once.
pub(crate) fn after_review<R: Runtime>(app: &AppHandle<R>, path: &str, branch: &str) {
    let (app, path, branch) = (app.clone(), path.to_string(), branch.to_string());
    tauri::async_runtime::spawn(async move {
        let Some(svc) = app.try_state::<DoppelService>().map(|s| s.inner().clone()) else {
            return;
        };
        let Some(common) = git_common_dir(&path) else {
            return;
        };
        let projects = projects(&app);
        for (slug, kind) in svc.published_on_branch(&common, &branch, &projects) {
            publish_and_tell(&app, &svc, &slug, kind).await;
        }
    });
}

/// Whether `branch`, checked out at `path`, is a fix of doppel's that raum
/// has yet to ask about or push. Nothing may push it before the developer's
/// Allow, so the review gate reviews it with read-only reviewers only
/// (`review::gate::read_only_reviewers`). Called when a review starts.
pub(crate) fn awaits_push<R: Runtime>(app: &AppHandle<R>, path: &str, branch: &str) -> bool {
    let Some(svc) = app.try_state::<DoppelService>().map(|s| s.inner().clone()) else {
        return false;
    };
    let Some(common) = git_common_dir(path) else {
        return false;
    };
    awaits_push_in(&svc, &common, branch, &projects(app))
}

/// [`awaits_push`] without the app.
fn awaits_push_in(
    svc: &DoppelService,
    common: &str,
    branch: &str,
    projects: &[(String, PathBuf)],
) -> bool {
    svc.published_on_branch(common, branch, projects)
        .iter()
        .any(|(slug, kind)| Subject::load(svc, slug, kind).is_some_and(|s| s.awaits_push()))
}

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
    let env = AppEnv { app: app.clone() };
    let outcome = publish(svc, &env, slug, &kind).await;
    info!(project = slug, ?kind, ?outcome, "doppel: publish");
    super::notify(app, slug);
}

/// Every project's slug and root.
fn projects<R: Runtime>(app: &AppHandle<R>) -> Vec<(String, PathBuf)> {
    let Some(state) = app.try_state::<AppHandleState>() else {
        return Vec::new();
    };
    let Ok(store) = state.config_store.lock() else {
        return Vec::new();
    };
    store
        .list_project_slugs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|slug| {
            let root = store.read_project(&slug).ok().flatten()?.root_path;
            Some((slug, root))
        })
        .collect()
}

// ---- the publisher --------------------------------------------------------

/// Publish the fix of card `item_id`. See [`publish`].
#[cfg(test)]
pub(crate) async fn publish_fix(
    svc: &DoppelService,
    env: &impl PublishEnv,
    slug: &str,
    item_id: &str,
) -> PublishOutcome {
    publish(svc, env, slug, &PublishKind::Fix(item_id.to_string())).await
}

/// Publish a fix, all code: what there is to push, where, whether the
/// review gate passed it, then the question (or, where doppel may push on
/// its own, the push). See [`PublishOutcome`].
pub(crate) async fn publish(
    svc: &DoppelService,
    env: &impl PublishEnv,
    slug: &str,
    kind: &PublishKind,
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
    // the branch is the pull request's, reviewed as any other.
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
    let autonomy = env.push_autonomy(slug);
    if autonomy == Autonomy::Off {
        return hand_over(svc, slug, &subject, rules::PUSH_OFF);
    }
    // The review gate, when it is on: the question waits for it, decided
    // as the `gh` wrapper decides for `gh pr create`.
    let reviewed = env.gate_active();
    if reviewed {
        match env.review(&common, &worktree, &dest.branch) {
            // Whatever it reviews: a shipping reviewer may just have
            // committed the head it will vouch for.
            Some(gate) if gate.status == GateStatus::Running => {
                return PublishOutcome::Reviewing(head);
            }
            Some(gate) if vouches(&gate, &head) => {}
            Some(gate) if covers(&gate, &head) && !gate.interrupted() => {
                let reason = review_reason(&gate);
                return hand_over(svc, slug, &subject, &reason);
            }
            // None yet, one cut off by quitting, or one of an earlier
            // commit.
            _ => {
                env.request_review(&worktree, &dest.branch, &head, &dest.base)
                    .await;
                return PublishOutcome::Reviewing(head);
            }
        }
    }
    let Some(changed) = changed_files(&common, &merge_base, &head) else {
        return hand_over(svc, slug, &subject, rules::UNKNOWN_CHANGE);
    };
    // On its own only where the developer let it, only after a review, and
    // never for a fix whose brief came from outside text or that changes how
    // the project is built, published or instructed.
    let why = rules::asks_first(&changed);
    if autonomy == Autonomy::Auto && reviewed && !subject.outside_input && why.is_none() {
        return push_and_open(svc, env, slug, &subject, &dest, &common, &head, &merge_base).await;
    }
    ask(svc, slug, &subject, &dest, &worktree, &head, &changed)
}

/// The review gate lets `head` through, as it would let `gh pr create`
/// through: a verdict that passed (or that the developer skipped, or a pull
/// request from before the gate) and speaks for that commit (it started
/// there, or its own reviewer committed it).
pub(crate) fn vouches(gate: &ReviewGate, head: &str) -> bool {
    covers(gate, head)
        && matches!(
            gate.status,
            GateStatus::Passed | GateStatus::Overridden | GateStatus::Exempt
        )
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

/// Steps 6 and 7 for exactly `sha`: push it to `dest` unless it is there,
/// then open the pull request (or find the open one), and say so once.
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
) -> PublishOutcome {
    if let Err(reason) = push(common, dest, sha) {
        return hand_over(svc, slug, subject, &reason);
    }
    let commits = git_at(
        common,
        &["log", "--format=%B", &format!("{merge_base}..{sha}")],
    )
    .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
    .unwrap_or_default();
    let body = rules::pr_body(&subject.why, &subject.evidence, &commits, sha);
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
    subject.update(svc, slug, |_, pushed| {
        first = pushed.as_deref() != Some(sha);
        *pushed = Some(sha.to_string());
        first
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

/// Push exactly `sha` to the recorded destination, never forced, without
/// hooks. Checks the remote branch before and after: before, it must not
/// exist (or already be `sha`, a push raum's quit cut off): a fix's branch
/// exists nowhere else until raum pushes it, so any other commit there was
/// pushed by someone else, and raum does not push over it. After, it must be
/// `sha`. `Err`: why nothing (more) is pushed.
fn push(common: &str, dest: &Destination, sha: &str) -> Result<(), String> {
    if dest.branch.trim().is_empty() || dest.branch == dest.base {
        return Err(rules::DEFAULT_BRANCH.to_string());
    }
    let refname = format!("refs/heads/{}", dest.branch);
    match ls_remote(common, &dest.url, &refname)?.as_deref() {
        Some(remote) if remote == sha => return Ok(()),
        Some(_) => return Err(rules::ON_THE_REMOTE.to_string()),
        None => {}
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
        Some(after) if after == sha => Ok(()),
        _ => Err("raum pushed it, but the remote branch does not show it.".to_string()),
    }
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
    let env = AppEnv { app: app.clone() };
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
    // What `trust` counts before it offers to push on its own.
    svc.mutate(slug, |ledger, _| {
        let count = if allow {
            &mut ledger.pushes_allowed
        } else {
            &mut ledger.pushes_declined
        };
        *count = count.saturating_add(1);
        true
    });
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
    if env.push_autonomy(slug) == Autonomy::Off {
        return not_pushed("pushing doppel's fixes is off for this project.");
    }
    let worktree = subject.worktree.clone().unwrap_or_default();
    let passed = !env.gate_active()
        || env
            .review(&common, &worktree, &dest.branch)
            .is_some_and(|g| vouches(&g, &sha));
    if !passed {
        return not_pushed(&format!(
            "the review gate has not passed commit {}.",
            short_sha(&sha)
        ));
    }
    let Some(merge_base) =
        base_commit(&common, &dest.base).and_then(|base| merge_base(&common, &sha, &base))
    else {
        return not_pushed("raum could not tell what the fix changes.");
    };
    match push_and_open(svc, env, slug, &subject, &dest, &common, &sha, &merge_base).await {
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
    subject.update(svc, slug, |handed, _| {
        first = !*handed;
        *handed = true;
        first
    });
    first
}

/// Why a review that did not pass leaves the fix to the developer.
fn review_reason(gate: &ReviewGate) -> String {
    use crate::commands::github::review_gate::ReviewerStatus;
    let detail = gate.reviewers.iter().find_map(|r| r.detail.as_deref());
    let logs: Vec<String> = gate
        .reviewers
        .iter()
        .filter(|r| r.started_at.is_some())
        .map(|r| r.log_path.clone())
        .collect();
    let failed = gate.status == GateStatus::Failed
        || gate
            .reviewers
            .iter()
            .any(|r| r.status == ReviewerStatus::Failed);
    rules::review_not_passed(failed, detail, &logs)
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

/// The review gate and `gh`, as the app has them.
pub(crate) struct AppEnv<R: Runtime> {
    app: AppHandle<R>,
}

impl<R: Runtime> AppEnv<R> {
    fn gate(&self) -> Option<crate::commands::github::ReviewGateService> {
        service_handle(self.app.try_state::<AppHandleState>()?.inner())
    }
}

impl<R: Runtime> PublishEnv for AppEnv<R> {
    /// Unreadable settings ask: never `auto` by default.
    fn push_autonomy(&self, slug: &str) -> Autonomy {
        let Some(state) = self.app.try_state::<AppHandleState>() else {
            return Autonomy::Ask;
        };
        let Ok(store) = state.config_store.lock() else {
            return Autonomy::Ask;
        };
        super::config_for_project(&store, slug).push
    }

    fn gate_active(&self) -> bool {
        self.gate().is_some_and(|g| g.is_active())
    }

    fn review(&self, common: &str, path: &str, branch: &str) -> Option<ReviewGate> {
        self.gate()?.branch_record(common, path, branch)
    }

    fn request_review(
        &self,
        path: &str,
        branch: &str,
        head: &str,
        base: &str,
    ) -> impl Future<Output = ()> + Send {
        let gate = self.gate();
        let (path, branch, head, base) = (
            path.to_string(),
            branch.to_string(),
            head.to_string(),
            base.to_string(),
        );
        async move {
            if let Some(gate) = gate {
                gate.request_pre_pr(&path, &branch, &head, Some(&base))
                    .await;
            }
        }
    }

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
