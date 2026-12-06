//! raum's publisher (plan 70, package A4): no fix pushes itself. A fix
//! session, and every reviewer that checks it, runs in a sandbox that can
//! commit but never reach a remote. raum pushes exactly the commit a
//! finished, passing, isolated review covered, to the destination recorded
//! when the fix started, and opens the pull request; when the commit changes
//! something the developer decides on it asks first (a `publish` duty), and
//! Allow pushes that one commit. Every step is code; no model takes part.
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

use raum_core::doppel::duty::publish as hold;
use raum_core::doppel::duty::{DutyKind, DutyState, Opened, Tell};
use raum_core::doppel::publish::{
    self as rules, Destination, GitDirSnapshot, HeldReason, git_dir_snapshot, held_paths,
    secret_shaped_paths, short_sha,
};
use raum_core::doppel::{Convention, ConventionState, DutyFilter, FixPr, ItemStatus, ThreadRole};
use tauri::{AppHandle, Manager, Runtime};
use tracing::{info, warn};

use super::DoppelService;
use super::service::now_ms;
use crate::commands::github::review_gate::{
    GateStatus, ReviewGate, covers, git_common_dir, passed_exactly, service_handle,
};
use crate::state::AppHandleState;

/// A diff larger than this is not read for secrets: it is held instead.
const MAX_DIFF_BYTES: usize = 8 * 1024 * 1024;
/// Reviews of a reviewer's own commit on top of the fix before raum stops.
const MAX_REVIEW_ROUNDS: u32 = 2;

/// What one publish attempt came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PublishOutcome {
    /// Pushed (or already on the remote) with this pull request open.
    Opened(u64),
    /// This commit waits for the developer's answer.
    Held(String),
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
    /// The review gate is switched on.
    fn gate_active(&self) -> bool;
    /// The newest review record of `branch` in the repository whose shared
    /// git directory is `common`, worktree `path`.
    fn review(&self, common: &str, path: &str, branch: &str) -> Option<ReviewGate>;
    /// Start an isolated review of exactly `head` in the worktree at `path`.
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

/// What raum publishes: the fix of a card, or a line for the project's
/// instruction file the developer allowed (plan 70 §3.1, L4b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PublishKind {
    /// The card's id.
    Fix(String),
    /// The convention's id (without the `C`).
    Convention(String),
}

impl PublishKind {
    /// What a held push names (`<item id>` or `C<convention id>`), and the
    /// lock key.
    pub(crate) fn target(&self) -> String {
        match self {
            Self::Fix(id) => id.clone(),
            Self::Convention(id) => format!("C{id}"),
        }
    }

    /// The kind a held push's target names. Item ids are lowercase hex, so
    /// a leading `C` is a convention.
    fn from_target(target: &str) -> Self {
        match target.strip_prefix('C') {
            Some(id) => Self::Convention(id.to_string()),
            None => Self::Fix(target.to_string()),
        }
    }
}

/// What the publisher reads of what it publishes, from the ledger.
#[derive(Debug, Clone)]
struct Subject {
    kind: PublishKind,
    /// The card, for a fix: what its posts and held push hang on.
    item_id: Option<String>,
    /// The card's title, or the pull request title of a line.
    title: String,
    destination: Option<Destination>,
    worktree: Option<String>,
    branch: String,
    handed_over: bool,
    taken_over: bool,
    live: bool,
    pushed: Option<String>,
    review_rounds: u32,
    snapshot: Option<GitDirSnapshot>,
    outside_input: bool,
    why: String,
    evidence: Vec<String>,
    /// A line: the file and the line the developer allowed, and the pull
    /// request body.
    approved: Option<(String, String)>,
    body: Option<String>,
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
                    review_rounds: item.fix_review_rounds,
                    snapshot: item.fix_git_snapshot.clone(),
                    // Its own text, or an investigation that read web
                    // pages, which its fix brief carries (plan 70 A7).
                    outside_input: item.outside_input || item.research_is_outside(),
                    why: item.why.clone(),
                    evidence: item.evidence.clone(),
                    approved: None,
                    body: None,
                })
            }
            PublishKind::Convention(id) => {
                let c = ledger.conventions.iter().find(|c| &c.id == id)?;
                Some(Self {
                    kind: kind.clone(),
                    item_id: None,
                    title: rules::convention_title(&c.line),
                    destination: c.destination.clone(),
                    worktree: c.worktree.clone(),
                    branch: c.branch.clone().unwrap_or_default(),
                    handed_over: c.handed_over,
                    taken_over: false,
                    live: matches!(c.state, ConventionState::Accepted | ConventionState::Opened),
                    pushed: c.pushed.clone(),
                    review_rounds: c.review_rounds,
                    snapshot: c.git_snapshot.clone(),
                    outside_input: false,
                    why: String::new(),
                    evidence: Vec::new(),
                    approved: Some((c.target.clone(), c.line.clone())),
                    body: Some(super::convention::pr_body(svc, slug, c)),
                })
            }
        }
    }

    /// The held push's subject target.
    fn target(&self) -> String {
        self.kind.target()
    }

    /// Change the ledger's record of it; `f` says whether it changed.
    fn update(
        &self,
        svc: &DoppelService,
        slug: &str,
        f: impl FnOnce(&mut bool, &mut u32, &mut Option<String>, &mut Option<&mut Convention>) -> bool,
    ) {
        svc.mutate(slug, |ledger, now| match &self.kind {
            PublishKind::Fix(id) => ledger.item_mut(id).is_some_and(|i| {
                let changed = f(
                    &mut i.fix_handed_over,
                    &mut i.fix_review_rounds,
                    &mut i.fix_pushed,
                    &mut None,
                );
                if changed {
                    i.updated_at_ms = now;
                }
                changed
            }),
            PublishKind::Convention(id) => ledger
                .conventions
                .iter_mut()
                .find(|c| &c.id == id)
                .is_some_and(|c| {
                    let (mut handed, mut rounds, mut pushed) =
                        (c.handed_over, c.review_rounds, c.pushed.clone());
                    let mut other = Some(&mut *c);
                    let changed = f(&mut handed, &mut rounds, &mut pushed, &mut other);
                    c.handed_over = handed;
                    c.review_rounds = rounds;
                    c.pushed = pushed;
                    changed
                }),
        });
    }
}

/// One publish at a time per card or line: a turn's end and a review's end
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
/// fix or the line it was for. From the review gate; returns at once.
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

/// Publish a fix or a line: steps 1–8 of plan 70's publisher, all code. See
/// [`PublishOutcome`].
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
    // 8. Nowhere to push.
    if dest.url.trim().is_empty() {
        return hand_over(svc, slug, &subject, rules::NO_REMOTE);
    }
    // 2. Taken over: from the delivery records, never the prompt's text.
    if subject.taken_over {
        return hand_over(svc, slug, &subject, rules::TAKEN_OVER);
    }
    // 3. The repository's git settings or hooks changed while it ran.
    if settings_changed(subject.snapshot.as_ref(), &common) {
        return settings_hand_over(svc, slug, &subject, &dest);
    }
    let Some(base) = base else {
        return hand_over(svc, slug, &subject, rules::UNKNOWN_CHANGE);
    };
    let Some(merge_base) = merge_base(&common, &head, &base) else {
        return hand_over(svc, slug, &subject, rules::UNKNOWN_CHANGE);
    };
    // 4. Review.
    if !env.gate_active() {
        return hand_over(svc, slug, &subject, rules::GATE_OFF);
    }
    let record = env
        .review(&common, &worktree, &dest.branch)
        .filter(|g| !g.interrupted());
    match record {
        Some(gate) if passed_exactly(&gate, &head) => {}
        Some(gate) if covers(&gate, &head) => match gate.status {
            GateStatus::Running => return PublishOutcome::Reviewing(head),
            GateStatus::Failed | GateStatus::Error => {
                let reason = review_reason(&gate);
                return hand_over(svc, slug, &subject, &reason);
            }
            // A reviewer's own commit on top: the new head is reviewed again,
            // at most twice.
            GateStatus::Passed => {
                if subject.review_rounds >= MAX_REVIEW_ROUNDS {
                    return hand_over(svc, slug, &subject, rules::REVIEW_ROUNDS);
                }
                subject.update(svc, slug, |_, rounds, _, _| {
                    *rounds += 1;
                    true
                });
                env.request_review(&worktree, &dest.branch, &head, &dest.base)
                    .await;
                return PublishOutcome::Reviewing(head);
            }
            GateStatus::Overridden | GateStatus::Exempt => {
                env.request_review(&worktree, &dest.branch, &head, &dest.base)
                    .await;
                return PublishOutcome::Reviewing(head);
            }
        },
        _ => {
            env.request_review(&worktree, &dest.branch, &head, &dest.base)
                .await;
            return PublishOutcome::Reviewing(head);
        }
    }
    // 5. Hold what the developer decides on.
    let Some((reasons, paths)) = holds(&common, &merge_base, &head, &subject) else {
        return hand_over(svc, slug, &subject, rules::UNKNOWN_CHANGE);
    };
    if !reasons.is_empty() {
        return hold_for_answer(
            svc, slug, &subject, &dest, &worktree, &head, &reasons, &paths,
        );
    }
    // 6–7. Push and open the pull request.
    push_and_open(svc, env, slug, &subject, &dest, &common, &head, &merge_base).await
}

/// Why the commit waits for a click, and the paths that say so; `None` when
/// what it changes could not be read. A line for the instruction file is
/// not held for changing what agents read when its commit is exactly the
/// line the developer allowed (`insert_line` of the file as it was, in that
/// file only); anything more is held for it.
fn holds(
    common: &str,
    merge_base: &str,
    head: &str,
    subject: &Subject,
) -> Option<(Vec<HeldReason>, Vec<String>)> {
    let range = format!("{merge_base}..{head}");
    let names = git_at(
        common,
        &["diff", "--name-only", "--no-renames", "-z", &range],
    )?;
    let changed: Vec<String> = String::from_utf8_lossy(&names.stdout)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    let diff = git_at(
        common,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            &range,
        ],
    )?;
    let mut held = held_paths(&changed);
    if let Some((path, line)) = &subject.approved {
        if exactly_the_line(common, merge_base, head, &changed, path, line) {
            held.retain(|(_, why)| *why != HeldReason::AgentInstructions);
        } else if !held
            .iter()
            .any(|(p, why)| p == path && *why == HeldReason::AgentInstructions)
        {
            held.push((path.clone(), HeldReason::AgentInstructions));
        }
    }
    let mut reasons = Vec::new();
    let mut paths = Vec::new();
    for (path, why) in held {
        reasons.push(why);
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    if diff.stdout.len() > MAX_DIFF_BYTES {
        reasons.push(HeldReason::SecretShaped);
    } else {
        for path in secret_shaped_paths(&String::from_utf8_lossy(&diff.stdout)) {
            reasons.push(HeldReason::SecretShaped);
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    if subject.outside_input {
        reasons.push(HeldReason::OutsideText);
    }
    Some((reasons, paths))
}

/// The commit changes `path` only, and exactly as adding `line` to it as it
/// was at `merge_base` would.
fn exactly_the_line(
    common: &str,
    merge_base: &str,
    head: &str,
    changed: &[String],
    path: &str,
    line: &str,
) -> bool {
    if changed != [path.to_string()] {
        return false;
    }
    let at = |rev: &str| {
        git_at(common, &["show", &format!("{rev}:{path}")])
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    let Some(after) = at(head) else {
        return false;
    };
    let before = at(merge_base).unwrap_or_default();
    raum_core::doppel::instructions::insert_line(&before, line).as_deref() == Some(after.as_str())
}

/// Open the held push for `head` (dropping the older ones of the same card
/// or line) and ask, once.
#[allow(clippy::too_many_arguments)]
fn hold_for_answer(
    svc: &DoppelService,
    slug: &str,
    subject: &Subject,
    dest: &Destination,
    worktree: &str,
    head: &str,
    reasons: &[HeldReason],
    paths: &[String],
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
        paths,
        now,
    );
    match store.open_duty(slug, new, now) {
        Ok(Opened::New(duty)) => {
            let text = match &subject.approved {
                Some((_, line)) => rules::convention_hold_question(
                    line,
                    paths,
                    head,
                    &dest.branch,
                    &repo_name(&dest.url),
                ),
                None => rules::hold_question(
                    &subject.title,
                    reasons,
                    paths,
                    head,
                    &dest.branch,
                    &repo_name(&dest.url),
                ),
            };
            svc.post_tell(
                slug,
                &Tell {
                    duty_id: duty.id,
                    item_id: subject.item_id.clone(),
                    text,
                    urgent: false,
                },
            );
            PublishOutcome::Held(head.to_string())
        }
        Ok(Opened::Existing(_)) => PublishOutcome::Held(head.to_string()),
        Ok(Opened::Refused(why)) => {
            warn!(project = slug, target, why, "doppel: held push not opened");
            PublishOutcome::Skipped("the held push could not be recorded")
        }
        Err(e) => {
            warn!(project = slug, target, error = %e, "doppel: held push not opened");
            PublishOutcome::Skipped("the held push could not be recorded")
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
    let body = match &subject.body {
        Some(body) => body.clone(),
        None => {
            let commits = git_at(
                common,
                &["log", "--format=%B", &format!("{merge_base}..{sha}")],
            )
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default();
            rules::pr_body(&subject.why, &subject.evidence, &commits, sha)
        }
    };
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
    subject.update(svc, slug, |_, _, pushed, convention| {
        first = pushed.as_deref() != Some(sha);
        *pushed = Some(sha.to_string());
        if let Some(c) = convention {
            if c.state == ConventionState::Accepted {
                c.state = ConventionState::Opened;
            }
            if c.pr.is_none() {
                c.pr = Some(FixPr {
                    number,
                    state: "open".into(),
                    checks: "none".into(),
                    ..FixPr::default()
                });
            }
        }
        first
    });
    if first {
        let text = match &subject.approved {
            Some((path, _)) => format!(
                "raum pushed {} to `{}` after its review passed and opened pull request #{number}, \
                 which adds the line to {path}.",
                short_sha(sha),
                dest.branch
            ),
            None => format!(
                "raum pushed {} to `{}` after its review passed and opened pull request #{number}.",
                short_sha(sha),
                dest.branch
            ),
        };
        svc.post(slug, ThreadRole::Event, &text, subject.item_id.as_deref());
    }
    PublishOutcome::Opened(number)
}

/// Push exactly `sha` to the recorded destination, never forced, without
/// hooks. Checks the remote branch before (absent, `sha` itself, or an
/// ancestor of it) and after (`sha`). `Err`: why nothing (more) is pushed.
fn push(common: &str, dest: &Destination, sha: &str) -> Result<(), String> {
    let refname = format!("refs/heads/{}", dest.branch);
    let before = ls_remote(common, &dest.url, &refname)?;
    match before.as_deref() {
        Some(remote) if remote == sha => return Ok(()),
        Some(remote) if !is_ancestor(common, remote, sha) => {
            return Err(rules::REMOTE_MOVED.to_string());
        }
        _ => {}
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

/// The developer's answer to a held push. The commit and the destination
/// come from the duty, never from the caller.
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
    // A fix's held push names its card; a line's names no card.
    if let PublishKind::Fix(id) = &kind
        && duty.item_id.as_deref() != Some(id.as_str())
    {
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
    match (&kind, &subject) {
        (PublishKind::Fix(id), _) => super::learning::clicked_on_card(svc, slug, id, verdict),
        (PublishKind::Convention(_), Some(s)) => {
            let line = s
                .approved
                .as_ref()
                .map(|(_, l)| l.as_str())
                .unwrap_or_default();
            super::learning::clicked(svc, slug, &kind.target(), line, verdict);
        }
        (PublishKind::Convention(_), None) => {}
    }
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
        let result = hold::declined(&sha);
        settle(DutyState::Dropped, &result);
        match &kind {
            PublishKind::Fix(item_id) => {
                svc.mutate(slug, |ledger, now| {
                    ledger.item_mut(item_id).is_some_and(|i| {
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
            }
            // The line stays committed in its worktree, left to the
            // developer; it is never proposed again.
            PublishKind::Convention(_) => {
                if let Some(s) = &subject {
                    s.update(svc, slug, |handed, _, _, convention| {
                        *handed = true;
                        if let Some(c) = convention {
                            c.state = ConventionState::Failed;
                        }
                        true
                    });
                }
            }
        }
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
        return not_pushed(match kind {
            PublishKind::Fix(_) => "the card is gone.",
            PublishKind::Convention(_) => "the line is gone.",
        });
    };
    if subject.destination.as_ref() != Some(&dest) {
        return not_pushed("where the fix goes changed after you were asked.");
    }
    let Some(common) = subject.worktree.as_deref().and_then(git_common_dir) else {
        return not_pushed("the fix's worktree is gone.");
    };
    let worktree = subject.worktree.clone().unwrap_or_default();
    let passed = env
        .review(&common, &worktree, &dest.branch)
        .is_some_and(|g| passed_exactly(&g, &sha));
    if !passed {
        return not_pushed(&format!(
            "the review that passed commit {} no longer stands.",
            short_sha(&sha)
        ));
    }
    if settings_changed(subject.snapshot.as_ref(), &common) {
        settings_hand_over(svc, slug, &subject, &dest);
        settle(
            DutyState::Dropped,
            "Not pushed: the repository's git settings or hooks changed.",
        );
        return Ok("Not pushed: the repository's git settings or hooks changed.".to_string());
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

/// Leave the fix or the line to the developer and say why, once (on the
/// card for a fix). A line left to them is closed as failed, so the next one
/// can be proposed; it is never proposed again.
fn hand_over(svc: &DoppelService, slug: &str, subject: &Subject, reason: &str) -> PublishOutcome {
    if first_hand_over(svc, slug, subject) {
        let worktree = subject.worktree.as_deref().unwrap_or_default();
        let text = match subject.kind {
            PublishKind::Fix(_) => rules::handed_over(&subject.branch, worktree, reason),
            PublishKind::Convention(_) => {
                rules::convention_handed_over(&subject.branch, worktree, reason)
            }
        };
        svc.post(slug, ThreadRole::Event, &text, subject.item_id.as_deref());
    }
    PublishOutcome::HandedOver(reason.to_string())
}

/// The repository's git settings or hooks changed while the fix ran.
fn settings_hand_over(
    svc: &DoppelService,
    slug: &str,
    subject: &Subject,
    dest: &Destination,
) -> PublishOutcome {
    let text = rules::git_settings_changed(&dest.branch);
    if first_hand_over(svc, slug, subject) {
        svc.post(slug, ThreadRole::Event, &text, subject.item_id.as_deref());
    }
    PublishOutcome::HandedOver(text)
}

/// Mark it handed over; whether it was not already.
fn first_hand_over(svc: &DoppelService, slug: &str, subject: &Subject) -> bool {
    let mut first = false;
    subject.update(svc, slug, |handed, _, _, convention| {
        first = !*handed;
        *handed = true;
        if let Some(c) = convention
            && first
            && matches!(c.state, ConventionState::Accepted | ConventionState::Opened)
        {
            c.state = ConventionState::Failed;
        }
        first
    });
    first
}

/// The git `config` or hooks of the repository differ from when the fix
/// started (a fix without a snapshot counts as changed).
fn settings_changed(then: Option<&GitDirSnapshot>, common: &str) -> bool {
    match (then, git_dir_snapshot(Path::new(common))) {
        (Some(then), Some(now)) => *then != now,
        _ => true,
    }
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

/// `host/owner/repo` of a remote URL, or the URL as it is.
fn repo_name(url: &str) -> String {
    crate::commands::github::gh::parse_remote_url(url).map_or_else(
        || url.to_string(),
        |r| format!("{}/{}/{}", r.host, r.owner, r.repo),
    )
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
                gate.request_publish_review(&path, &branch, &head, &base)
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
