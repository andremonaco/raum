//! Starting a fix: a fresh worktree on a `doppel/…` branch and a background
//! harness session in it, started with the fix prompt.
//!
//! A fix on a harness that can be kept from pushing runs with that
//! harness's worker flags only (an OS sandbox without network that can
//! commit, never the user's own flags) and without the credentials in its
//! environment; raum pushes the commit after the developer's Allow on its
//! question, or where they said to handle its stage (`publish::unasked`). A fix doppel starts on its own runs only there
//! ([`fix_harness`]). A fix the developer clicks runs on the project's harness: where that one cannot be kept from
//! pushing, it is an ordinary session with the developer's own flags, and
//! raum never publishes it (no destination is recorded); they push it.
//!
//! This runs in the backend so a fix doppel decides on starts whether or
//! not a window is listening. The session is an ordinary background session
//! ([`crate::commands::terminal::spawn_background`]): tracked in
//! `sessions.toml`, announced through the normal session-upsert event, a
//! chip in the dock and closable from there — every live tmux session stays
//! user-visible without a pane.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use raum_core::agent::AgentKind;
use raum_core::config::{Autonomy, DoppelConfig};
use raum_core::doppel::duty::{Opened, fix};
use raum_core::doppel::harness::{
    HARNESSES, HeadlessHarness, fix_harness, harness_for, worker_git_dirs,
};
use raum_core::doppel::publish::{Destination, strip_userinfo};
use raum_core::doppel::{
    ActivityKind, Actor, DoppelItem, EscalationMode, ItemStatus, Ledger, ThreadRole,
    build_fix_prompt,
};
use raum_core::harness::ModelOverride;
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tracing::{info, warn};

use super::service::{ActivityGuard, DoppelService, now_ms, resolve_strong_harness};
use crate::commands::terminal::SessionFlags;
use crate::commands::worktree::{WorktreeCreateOptions, worktree_create};
use crate::state::AppHandleState;

/// A fix session started. Payload: `projectSlug`, `itemId`, `sessionId`,
/// `worktreePath`, `branch`, `auto`. The session itself reaches the
/// frontend through `terminal-session-upserted`; this says which card it
/// belongs to, at once.
pub const DOPPEL_FIX_STARTED_EVENT: &str = "doppel-fix-started";

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// Thread lines quote at most this much of an error.
const ERROR_CHARS: usize = 200;

/// Why doppel does not start a fix on its own when no installed harness can
/// run one that cannot push.
const NO_ISOLATED_WORKER: &str = "no installed agent can run a fix that cannot push";

/// Added to the line that says a fix started when raum will not push it: a
/// click on a harness that cannot be kept from pushing.
const FIX_NOT_PUBLISHED: &str = " It runs with your own agent settings, so raum does not push it: \
push the branch yourself when it is done.";

/// Unset in a fix session's environment. An extra layer only: credential
/// files stay reachable without the sandbox, which is what keeps it from
/// pushing.
pub(super) const WORKER_UNSET_ENV: &[&str] = &[
    "SSH_AUTH_SOCK",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
];

/// Set in a fix session's environment: git never prompts for a password.
pub(super) const WORKER_SET_ENV: &[(&str, &str)] = &[("GIT_TERMINAL_PROMPT", "0")];

/// Who asked for the fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixOrigin {
    /// doppel, on its own (`fix = "auto"`). Every autonomy gate applies.
    Auto,
    /// The user clicked "Fix in a worktree".
    User,
}

/// What `doppel_fix` returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoppelFixStarted {
    pub session_id: String,
    pub worktree_path: String,
    pub branch: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FixStartedEvent<'a> {
    project_slug: &'a str,
    item_id: &'a str,
    #[serde(flatten)]
    started: &'a DoppelFixStarted,
    auto: bool,
}

/// Why a fix did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FixError {
    /// Not attempted: a gate said no. Nothing ran, nothing to report.
    Refused(String),
    /// Attempted and failed (worktree, harness). Said in the thread.
    Failed(String),
}

/// The exact text a fix session is started with — the one source for
/// `doppel_fix_prompt` and [`dispatch_fix`].
pub fn fix_prompt(item: &DoppelItem, ledger: &Ledger) -> String {
    build_fix_prompt(item, ledger)
}

/// Everything needed to start a fix for one item, decided before anything
/// runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FixJob {
    pub branch: String,
    pub prompt: String,
    pub harness: AgentKind,
    pub model: Option<ModelOverride>,
}

/// `doppel/<title-slug>-<attempt>-<id>`. It ends in the item id, which is
/// how a pull request on a branch started before branches were recorded is
/// recognised; the attempt keeps a second try (the item was reopened) off
/// the first one's branch, which still exists.
pub(super) fn attempt_branch(item: &DoppelItem, now_ms: u64) -> String {
    let base = super::fix_branch(item);
    let stem = base.strip_suffix(item.id.as_str()).unwrap_or(&base);
    let attempt = now_ms / 1000 % 0x1_0000;
    format!("{stem}{attempt:04x}-{}", item.id)
}

/// Branch, prompt, harness and model for fixing `id`. Only an open item
/// can be fixed.
pub(super) fn plan_fix(
    ledger: &Ledger,
    id: &str,
    harness: Option<AgentKind>,
    cfg: &DoppelConfig,
    now_ms: u64,
) -> Result<FixJob, String> {
    let item = ledger
        .items
        .iter()
        .find(|i| i.id == id && i.status == ItemStatus::Open)
        .ok_or("item is not open")?;
    Ok(FixJob {
        branch: attempt_branch(item, now_ms),
        prompt: fix_prompt(item, ledger),
        harness: harness.ok_or("no harness installed")?,
        model: cfg.strong.model_override(),
    })
}

/// Why no fix starts for this project at all, not even on a click: doppel
/// or its fixes are switched off there. The inbox offers the button by the
/// global settings; the project's own `[doppel]`, or the repository's, may
/// switch fixes off on its own.
pub(super) fn fixes_switched_off(cfg: &DoppelConfig) -> Option<&'static str> {
    if !cfg.enabled {
        Some("doppel is off for this project")
    } else if cfg.fix == Autonomy::Off {
        Some("fixes are switched off for this project")
    } else {
        None
    }
}

/// Why doppel may not start a fix for `item` on its own right now, beyond
/// [`DoppelService::may_auto_fix`] (one in flight, two a day, nothing a
/// stranger wrote). Checked again at dispatch time: the look that asked for
/// the fix may be minutes old.
pub(super) fn auto_fix_refusal(
    cfg: &DoppelConfig,
    ledger: &Ledger,
    item_id: &str,
    isolatable: bool,
    backing_off: bool,
    now_ms: u64,
) -> Option<&'static str> {
    let Some(item) = ledger
        .items
        .iter()
        .find(|i| i.id == item_id && i.status == ItemStatus::Open)
    else {
        return Some("item is not open");
    };
    if !cfg.enabled {
        Some("doppel is off")
    } else if cfg.fix_for(item.work_stage()) != Autonomy::Auto {
        Some("fixes wait for a click")
    } else if ledger.paused || cfg.paused {
        Some("doppel is paused for this project")
    } else if !isolatable {
        Some(NO_ISOLATED_WORKER)
    } else if backing_off {
        Some("the plan is nearly used up")
    } else if item.outside_input {
        Some("it came from text written outside the project")
    } else if item.research_is_outside() {
        Some("its investigation could read web pages")
    } else if item.fix_declined {
        Some("you said no to pushing its last fix")
    } else if item.fix_not_now {
        Some("you said not now to fixing it")
    } else if item.pr.as_ref().is_some_and(|pr| pr.state == "open") {
        // Reopened (its session went quiet) while the last attempt's pull
        // request is still open: a new attempt would orphan it.
        Some("a pull request for it is still open")
    } else if now_ms.saturating_sub(item.fix_failed_at_ms) < DAY_MS {
        Some("the last attempt failed less than a day ago")
    } else {
        None
    }
}

/// The installed harnesses doppel can run on.
fn installed_harnesses() -> Vec<AgentKind> {
    HARNESSES
        .iter()
        .map(|h| h.kind())
        .filter(|k| which::which(k.binary_name()).is_ok())
        .collect()
}

/// Some installed harness can run a fix that cannot push: [`fix_harness`]
/// falls back to any of them, so this is what decides whether doppel may
/// start a fix on its own at all.
pub(super) fn isolated_worker_installed() -> bool {
    fix_harness(None, &installed_harnesses()).is_some()
}

/// Where a fix runs, and whether raum publishes it.
#[derive(Clone, Copy)]
enum FixWorker {
    /// A harness that can be kept from pushing: its worker flags only, and
    /// raum pushes the commit (`publish.rs`).
    Isolated(&'static dyn HeadlessHarness),
    /// The developer's click on a harness that cannot be kept from pushing:
    /// an ordinary session with their own flags. raum never publishes it.
    Visible(AgentKind),
}

impl FixWorker {
    fn kind(self) -> AgentKind {
        match self {
            Self::Isolated(h) => h.kind(),
            Self::Visible(kind) => kind,
        }
    }
}

/// Where a fix for `origin` runs. doppel on its own needs a harness that
/// can be kept from pushing ([`fix_harness`]: the project's, else another
/// installed one); `None` when none is installed. A click runs on the
/// project's harness `project`, whatever it can do.
fn worker_for(
    origin: FixOrigin,
    project: Option<AgentKind>,
    installed: &[AgentKind],
) -> Option<FixWorker> {
    match origin {
        FixOrigin::Auto => fix_harness(project, installed).map(FixWorker::Isolated),
        FixOrigin::User => {
            let kind = project?;
            Some(
                match harness_for(kind).filter(|h| h.capabilities().isolated_worker) {
                    Some(h) => FixWorker::Isolated(h),
                    None => FixWorker::Visible(kind),
                },
            )
        }
    }
}

/// How a fix session on `worker` starts in `worktree`. Isolated: its worker
/// flags only, never the user's own, and the credentials taken out of its
/// environment (`None` when the harness gives no worker flags). Visible:
/// the user's own flags, as any session they start.
fn worker_session(worker: FixWorker, worktree: &Path, git_dirs: &[String]) -> Option<SessionFlags> {
    match worker {
        FixWorker::Isolated(harness) => Some(SessionFlags::Only {
            flags: harness.worker_flags(worktree, git_dirs)?,
            unset_env: WORKER_UNSET_ENV,
            set_env: WORKER_SET_ENV,
        }),
        FixWorker::Visible(_) => Some(SessionFlags::Own),
    }
}

/// What the fix records about where it runs, read once it has its worktree:
/// the git directories it may write and where its commit goes. Empty for a
/// fix raum does not publish.
#[derive(Default)]
struct FixPlace {
    git_dirs: Vec<String>,
    destination: Option<Destination>,
}

/// [`FixPlace`] for the worktree at `path` on `branch`. `None` when git
/// cannot say where its git directories are: without them the session
/// could not commit.
fn fix_place(path: &str, branch: &str) -> Option<FixPlace> {
    use crate::git::{default_branch, git_common_dir};
    let common = git_common_dir(path)?;
    let own = git_output(path, &["rev-parse", "--path-format=absolute", "--git-dir"])?;
    let destination =
        git_output(path, &["remote", "get-url", "--push", "origin"]).map(|url| Destination {
            url: strip_userinfo(&url),
            branch: branch.to_string(),
            base: default_branch(path),
        });
    Some(FixPlace {
        git_dirs: worker_git_dirs(Path::new(&common), Path::new(&own)),
        destination,
    })
}

/// One line of `git <args>` in `path`, trimmed; `None` when it failed or
/// said nothing.
fn git_output(path: &str, args: &[&str]) -> Option<String> {
    let out = crate::git::git_cmd(path).args(args).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// Record on the item that a fix session started on it. Returns whether
/// the item changed.
pub(super) fn mark_fix_started(
    ledger: &mut Ledger,
    id: &str,
    started: &StartedFix,
    origin: FixOrigin,
    now_ms: u64,
) -> bool {
    let (harness, started, destination) = (started.harness, &started.started, &started.destination);
    let Some(item) = ledger.item_mut(id) else {
        return false;
    };
    item.status = ItemStatus::Claimed;
    item.dispatched = true;
    item.claimed_by = Some(started.session_id.clone());
    item.claimed_harness = Some(harness);
    item.claimed_by_look = false;
    item.snoozed_until_ms = None;
    item.recommended = None;
    // A new attempt: its pull request is yet to come.
    item.pr = None;
    item.fix_branch = Some(started.branch.clone());
    item.fix_worktree = Some(started.worktree_path.clone());
    item.fix_harness = Some(harness);
    item.fix_destination.clone_from(destination);
    // What the publisher knows of the last attempt starts over.
    item.fix_session = Some(started.session_id.clone());
    item.fix_taken_over = false;
    item.fix_handed_over = false;
    item.fix_pushed = None;
    if origin == FixOrigin::User {
        // Their click is a new decision about this card.
        item.fix_declined = false;
        item.fix_not_now = false;
    }
    item.dispatched_at_ms = now_ms;
    item.dispatch_auto = origin == FixOrigin::Auto;
    item.fix_failed_at_ms = 0;
    item.updated_at_ms = now_ms;
    true
}

/// Record the started fix on its card, then open the duty that follows it
/// past its merge (`duty::fix::open_fix`). Returns whether the card changed.
pub(super) fn record_fix_started(
    svc: &DoppelService,
    slug: &str,
    item_id: &str,
    started: &StartedFix,
    origin: FixOrigin,
) -> bool {
    let changed = svc.mutate(slug, |ledger, now| {
        mark_fix_started(ledger, item_id, started, origin, now)
    });
    if changed {
        match fix::open_fix(svc.store(), slug, &svc.ledger(slug), item_id, now_ms()) {
            Ok(Opened::Refused(why)) => {
                info!(
                    project = slug,
                    item = item_id,
                    why,
                    "doppel: no fix duty opened"
                );
            }
            Err(e) => {
                warn!(error = %e, project = slug, item = item_id, "doppel: fix duty not opened");
            }
            Ok(_) => {}
        }
    }
    changed
}

/// A fix session that started: the session, the harness it runs on and
/// where its commit goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StartedFix {
    pub started: DoppelFixStarted,
    pub harness: AgentKind,
    pub destination: Option<Destination>,
}

/// Reserve a card against duplicate launches and a project against
/// concurrent automatic launches. A key with no item ID reserves the project.
type StartingKey = (String, Option<String>);
static STARTING: LazyLock<Mutex<HashSet<StartingKey>>> = LazyLock::new(Mutex::default);

struct Starting(StartingKey);

impl Starting {
    fn claim(slug: &str, id: Option<&str>) -> Option<Self> {
        let key = (slug.to_string(), id.map(str::to_string));
        if !STARTING.lock().ok()?.insert(key.clone()) {
            return None;
        }
        Some(Self(key))
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        if let Ok(mut set) = STARTING.lock() {
            set.remove(&self.0);
        }
    }
}

/// Start a fix for `item_id`: worktree, background session, bookkeeping,
/// events. An automatic fix goes through every autonomy gate first and,
/// when one says no, leaves the recommendation on the card instead. A
/// failure is written into the thread on the card.
pub async fn dispatch_fix<R: Runtime>(
    app: &AppHandle<R>,
    slug: &str,
    item_id: &str,
    origin: FixOrigin,
) -> Result<DoppelFixStarted, String> {
    let Some(_starting) = Starting::claim(slug, Some(item_id)) else {
        return Err("a fix for this is already starting".to_string());
    };
    // Keep this reservation until the session and branch are recorded on
    // the card. The next automatic start will then see the ledger claim.
    let auto_slot = (origin == FixOrigin::Auto)
        .then(|| Starting::claim(slug, None))
        .flatten();
    let svc = app.state::<DoppelService>().inner().clone();
    let result = if origin == FixOrigin::Auto && auto_slot.is_none() {
        Err(FixError::Refused(
            "an automatic fix is already starting".to_string(),
        ))
    } else {
        start_fix(app, &svc, slug, item_id, origin).await
    };
    match result {
        Ok((fix, activity, unconfirmed)) => {
            record_fix_started(&svc, slug, item_id, &fix, origin);
            let published = fix.destination.is_some();
            let started = fix.started;
            if origin == FixOrigin::Auto {
                super::learning::acted_on_card(
                    &svc,
                    slug,
                    item_id,
                    Actor::Doppel,
                    "fix",
                    Some(&started.session_id),
                );
            }
            let mut line = match (origin, unconfirmed) {
                (_, true) => format!(
                    "tmux has yet to confirm the fix on `{}`. Its session is in the dock.",
                    started.branch
                ),
                (FixOrigin::Auto, false) => format!(
                    "Started a fix on my own in a new worktree on `{}`.",
                    started.branch
                ),
                (FixOrigin::User, false) => {
                    format!("Started a fix in a new worktree on `{}`.", started.branch)
                }
            };
            if !published {
                line.push_str(FIX_NOT_PUBLISHED);
            }
            svc.post(slug, ThreadRole::Event, &line, Some(item_id));
            // Ended only now that the item is claimed, so the card never
            // reads as idle in between. Ending it tells the frontend.
            drop(activity);
            let event = FixStartedEvent {
                project_slug: slug,
                item_id,
                started: &started,
                auto: origin == FixOrigin::Auto,
            };
            if let Err(e) = app.emit(DOPPEL_FIX_STARTED_EVENT, event) {
                warn!(error = %e, "doppel-fix-started emit failed");
            }
            info!(
                project = slug,
                item = item_id,
                branch = %started.branch,
                ?origin,
                unconfirmed,
                "doppel: fix session recorded"
            );
            Ok(started)
        }
        Err(FixError::Refused(why)) => {
            if origin == FixOrigin::Auto {
                info!(
                    project = slug,
                    item = item_id,
                    why = %why,
                    "doppel: not starting a fix on its own"
                );
                // The look wanted a fix: the card keeps that as a
                // recommendation for the user to act on.
                let changed = svc.mutate(slug, |ledger, _| {
                    ledger.item_mut(item_id).is_some_and(|item| {
                        item.status == ItemStatus::Open
                            && item.recommended.replace(EscalationMode::Fix)
                                != Some(EscalationMode::Fix)
                    })
                });
                if changed {
                    super::notify(app, slug);
                }
            } else {
                // A click that could not start (no harness, the card moved
                // on) is said on the card too, as the click's own errors
                // used to be. Not a failed attempt: nothing ran.
                let short: String = why.chars().take(ERROR_CHARS).collect();
                svc.post(
                    slug,
                    ThreadRole::Event,
                    &format!("Could not start the fix: {short}"),
                    Some(item_id),
                );
                super::notify(app, slug);
            }
            Err(why)
        }
        Err(FixError::Failed(error)) => {
            warn!(
                project = slug,
                item = item_id,
                error = %error,
                "doppel: fix could not start"
            );
            svc.mutate(slug, |ledger, now| {
                ledger.item_mut(item_id).is_some_and(|item| {
                    item.fix_failed_at_ms = now;
                    true
                })
            });
            let short: String = error.chars().take(ERROR_CHARS).collect();
            svc.post(
                slug,
                ThreadRole::Event,
                &format!("Could not start the fix: {short}"),
                Some(item_id),
            );
            super::notify(app, slug);
            Err(error)
        }
    }
}

/// Gates, worktree and session. Once every gate has passed, the fix shows
/// as being started; the returned guard keeps it so until the caller has
/// recorded the claim.
async fn start_fix<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    slug: &str,
    item_id: &str,
    origin: FixOrigin,
) -> Result<(StartedFix, ActivityGuard<R>, bool), FixError> {
    crate::native_term::ensure_library().map_err(FixError::Refused)?;
    // The settings in force for this project (its own `[doppel]` and the
    // repository's may only lower what doppel does).
    let project_cfg = {
        let state = app.state::<AppHandleState>();
        let store = state
            .config_store
            .lock()
            .map_err(|e| FixError::Refused(e.to_string()))?;
        super::config_for_project(&store, slug)
    };
    let cfg = &project_cfg;
    if let Some(why) = fixes_switched_off(cfg) {
        return Err(FixError::Refused(why.to_string()));
    }
    let harness = resolve_strong_harness(
        cfg,
        super::project_default(&app.state::<AppHandleState>(), slug),
    );
    let worker = worker_for(origin, harness, &installed_harnesses());
    let ledger = svc.ledger(slug);
    let now = now_ms();
    if origin == FixOrigin::Auto {
        let runs_on = worker.map(FixWorker::kind).or(harness);
        let backing_off = svc.backing_off(cfg, runs_on);
        if let Some(why) =
            auto_fix_refusal(cfg, &ledger, item_id, worker.is_some(), backing_off, now)
        {
            return Err(FixError::Refused(why.to_string()));
        }
        if svc.budget_spent(&app.state::<AppHandleState>(), cfg) {
            return Err(FixError::Refused("today's budget is spent".to_string()));
        }
        if !svc.may_auto_fix(slug, item_id) {
            return Err(FixError::Refused(
                "one fix is already running, or two ran today".to_string(),
            ));
        }
    }
    let job = plan_fix(&ledger, item_id, worker.map(FixWorker::kind), cfg, now)
        .map_err(FixError::Refused)?;
    let Some(worker) = worker else {
        return Err(FixError::Refused("no harness installed".to_string()));
    };
    let activity = svc.begin_activity(
        app,
        slug,
        ActivityKind::StartingFix,
        Some(item_id),
        None,
        origin == FixOrigin::Auto,
    );

    let options = WorktreeCreateOptions {
        create_branch: true,
        from_ref: None,
        base_branch: None,
        skip_hydration: false,
        path_strategy: None,
        path_pattern_override: None,
    };
    // Nobody watches the progress of a worktree doppel creates.
    let progress = Channel::new(|_| Ok(()));
    let created = worktree_create(
        app.clone(),
        app.state(),
        slug.to_string(),
        job.branch.clone(),
        Some(options),
        progress,
    )
    .await;
    // The sidebar learns of the new worktree the way it learns of one made
    // outside raum.
    let _ = app.emit(
        "worktree-branches-changed",
        serde_json::json!({ "slug": slug }),
    );
    let created = created.map_err(FixError::Failed)?;

    // Where it may write, what the git directory looks like and where its
    // commit goes, before the session can touch any of it. A fix raum does
    // not publish records none of it.
    let place = if let FixWorker::Isolated(_) = worker {
        let (path, branch) = (created.path.clone(), created.branch.clone());
        tauri::async_runtime::spawn_blocking(move || fix_place(&path, &branch))
            .await
            .ok()
            .flatten()
            .ok_or_else(|| {
                FixError::Failed("git could not say where the worktree commits".into())
            })?
    } else {
        FixPlace::default()
    };
    let flags =
        worker_session(worker, Path::new(&created.path), &place.git_dirs).ok_or_else(|| {
            FixError::Failed("the harness gave no flags for a fix that cannot push".into())
        })?;
    let launch = crate::commands::terminal::spawn_background(
        app.clone(),
        slug.to_string(),
        Some(created.path.clone()),
        job.harness,
        Some(job.prompt),
        raum_core::provenance::PromptAuthor::Doppel,
        job.model,
        flags,
    )
    .await
    .map_err(FixError::Failed)?;
    Ok((
        StartedFix {
            started: DoppelFixStarted {
                session_id: launch.session_id,
                worktree_path: created.path,
                branch: created.branch,
            },
            harness: job.harness,
            destination: place.destination,
        },
        activity,
        launch.unconfirmed.is_some(),
    ))
}

/// A look asked for a fix and fixes may run on their own: start it in the
/// background.
pub fn spawn_auto_fix<R: Runtime>(app: &AppHandle<R>, slug: &str, item_id: &str) {
    let (handle, slug, id) = (app.clone(), slug.to_string(), item_id.to_string());
    tauri::async_runtime::spawn(async move {
        if let Err(e) = dispatch_fix(&handle, &slug, &id, FixOrigin::Auto).await {
            info!(project = %slug, item = %id, error = %e, "doppel: automatic fix did not start");
        }
    });
}

/// "Fix in a worktree": start the fix now. Resolves once the session runs.
#[tauri::command]
pub async fn doppel_fix<R: Runtime>(
    app: AppHandle<R>,
    project_slug: String,
    id: String,
) -> Result<DoppelFixStarted, String> {
    let svc = app.state::<DoppelService>().inner().clone();
    super::learning::clicked_on_card(&svc, &project_slug, &id, "fix");
    dispatch_fix(&app, &project_slug, &id, FixOrigin::User).await
}

/// "Not now" under doppel's question whether to fix card `id`: the question
/// is not asked again and no fix of it starts on its own. The card stays
/// open and its menu still starts one. The click is kept for learning.
#[tauri::command(async)]
pub fn doppel_fix_not_now<R: Runtime>(
    app: AppHandle<R>,
    svc: tauri::State<'_, DoppelService>,
    project_slug: String,
    id: String,
) {
    fix_not_now(&svc, &project_slug, &id);
    super::notify(&app, &project_slug);
}

fn fix_not_now(svc: &DoppelService, slug: &str, id: &str) -> bool {
    super::learning::clicked_card(svc, slug, id, "fix_not_now", |ledger, now| {
        let Some(item) = ledger
            .item_mut(id)
            .filter(|i| i.status == ItemStatus::Open && !i.fix_not_now)
        else {
            return false;
        };
        item.fix_not_now = true;
        item.updated_at_ms = now;
        true
    })
}

/// Whether a fix the developer clicks runs where raum can keep it from
/// pushing, so that raum asks before it pushes the commit. On any other
/// harness it is their own session, which may push by itself.
pub(super) fn clicked_fix_asks_before_push(harness: Option<AgentKind>) -> bool {
    harness
        .and_then(harness_for)
        .is_some_and(|h| h.capabilities().isolated_worker)
}

/// The exact text a fix session for `id` is started with.
#[tauri::command(async)]
pub fn doppel_fix_prompt(
    svc: tauri::State<'_, DoppelService>,
    project_slug: String,
    id: String,
) -> Result<String, String> {
    prompt_for(&svc.ledger(&project_slug), &id)
}

/// What `doppel_fix_prompt` answers for `id`.
fn prompt_for(ledger: &Ledger, id: &str) -> Result<String, String> {
    ledger
        .items
        .iter()
        .find(|i| i.id == id)
        .map(|item| fix_prompt(item, ledger))
        .ok_or_else(|| "no such item".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use raum_core::harness::harness_launch_command_with_prompt_and_override;

    #[test]
    fn starting_automatic_fixes_reserve_the_project_until_the_guard_drops() {
        let slug = "test-starting-fixes";
        let first = Starting::claim(slug, Some("first")).unwrap();
        let project = Starting::claim(slug, None).unwrap();
        let _second = Starting::claim(slug, Some("second")).unwrap();
        assert!(Starting::claim(slug, Some("first")).is_none());
        assert!(Starting::claim(slug, None).is_none());
        assert!(Starting::claim("another-project", None).is_some());

        drop(project);
        drop(first);
        assert!(Starting::claim(slug, None).is_some());
        assert!(Starting::claim(slug, Some("first")).is_some());
    }

    fn item(id: &str, title: &str) -> DoppelItem {
        DoppelItem {
            id: id.into(),
            title: title.into(),
            prompt: "Bump lodash to 4.17.21.".into(),
            why: "CVE-2020-8203 is reachable".into(),
            evidence: vec!["package.json:12".into()],
            ..DoppelItem::default()
        }
    }

    fn ledger(items: Vec<DoppelItem>) -> Ledger {
        Ledger {
            items,
            ..Ledger::default()
        }
    }

    #[test]
    fn the_prompt_shown_is_the_prompt_the_session_gets() {
        let l = ledger(vec![item("ab12cd", "Upgrade lodash")]);
        let job = plan_fix(
            &l,
            "ab12cd",
            Some(AgentKind::ClaudeCode),
            &DoppelConfig::default(),
            0,
        )
        .unwrap();
        // What "What the agent will be told" shows is what it is told.
        assert_eq!(Ok(job.prompt.clone()), prompt_for(&l, "ab12cd"));
        assert!(prompt_for(&l, "nosuch").is_err());
        assert!(job.prompt.starts_with("(doppel:ab12cd)\n"));
        // raum pushes and opens the pull request, not the session.
        assert!(
            job.prompt
                .contains("Do not push and do not open a pull request")
        );
    }

    #[test]
    fn only_an_open_item_with_a_harness_can_be_fixed() {
        let mut open = item("aa0001", "x");
        open.status = ItemStatus::Open;
        let mut claimed = item("aa0002", "y");
        claimed.status = ItemStatus::Claimed;
        let l = ledger(vec![open, claimed]);
        let cfg = DoppelConfig::default();
        let codex = Some(AgentKind::Codex);
        assert!(plan_fix(&l, "aa0001", codex, &cfg, 0).is_ok());
        assert_eq!(
            plan_fix(&l, "aa0002", codex, &cfg, 0).unwrap_err(),
            "item is not open"
        );
        assert_eq!(
            plan_fix(&l, "nosuch", codex, &cfg, 0).unwrap_err(),
            "item is not open"
        );
        assert_eq!(
            plan_fix(&l, "aa0001", None, &cfg, 0).unwrap_err(),
            "no harness installed"
        );
    }

    #[test]
    fn fix_branches_end_in_the_item_id_and_differ_per_attempt() {
        let it = item("ab12cd", "Upgrade lodash (CVE-2020-8203)!");
        let first = attempt_branch(&it, 1_000_000);
        let second = attempt_branch(&it, 1_005_000);
        assert_eq!(first, "doppel/upgrade-lodash-cve-2020-8203-03e8-ab12cd");
        assert_ne!(first, second);
        assert!(second.ends_with("-ab12cd"));
        assert_eq!(
            attempt_branch(&item("ab12cd", "???"), 0),
            "doppel/0000-ab12cd"
        );
        // What the ledger matches a pull request by, before branches were
        // recorded: `doppel/…-<id>`.
        let mut l = ledger(vec![it]);
        l.items[0].dispatched = true;
        let pr = raum_core::doppel::FixPr {
            number: 1,
            state: "open".into(),
            ..raum_core::doppel::FixPr::default()
        };
        assert_eq!(l.note_fix_prs(&[(first, pr)], 1).len(), 1);
    }

    #[test]
    fn not_now_keeps_a_fix_from_starting_on_its_own_until_the_developer_starts_one() {
        let auto = DoppelConfig {
            enabled: true,
            fix: Autonomy::Auto,
            ..DoppelConfig::default()
        };
        let mut l = ledger(vec![item("aa0001", "x")]);
        l.items[0].fix_not_now = true;
        assert_eq!(
            auto_fix_refusal(&auto, &l, "aa0001", true, false, DAY_MS * 10),
            Some("you said not now to fixing it")
        );
        l.items[0].fix_not_now = false;
        assert_eq!(
            auto_fix_refusal(&auto, &l, "aa0001", true, false, DAY_MS * 10),
            None
        );
    }

    #[test]
    fn doppel_starts_a_fix_on_its_own_only_when_every_gate_allows() {
        let auto = DoppelConfig {
            enabled: true,
            fix: Autonomy::Auto,
            ..DoppelConfig::default()
        };
        let mut l = ledger(vec![item("aa0001", "x")]);
        let day = DAY_MS;
        assert_eq!(
            auto_fix_refusal(&auto, &l, "aa0001", true, false, day * 10),
            None
        );
        assert!(
            auto_fix_refusal(&DoppelConfig::default(), &l, "aa0001", true, false, day).is_some(),
            "fix = ask"
        );
        let off = DoppelConfig {
            enabled: false,
            ..auto.clone()
        };
        assert!(auto_fix_refusal(&off, &l, "aa0001", true, false, day).is_some());
        assert!(
            auto_fix_refusal(&auto, &l, "aa0001", true, true, day).is_some(),
            "plan back-off"
        );
        assert!(auto_fix_refusal(&auto, &l, "nosuch", true, false, day).is_some());
        l.items[0].fix_failed_at_ms = day * 10 - 1000;
        assert!(
            auto_fix_refusal(&auto, &l, "aa0001", true, false, day * 10).is_some(),
            "failed an hour ago"
        );
        assert_eq!(
            auto_fix_refusal(&auto, &l, "aa0001", true, false, day * 12),
            None
        );
        l.items[0].outside_input = true;
        assert!(
            auto_fix_refusal(&auto, &l, "aa0001", true, false, day * 12).is_some(),
            "outside text"
        );
        l.items[0].outside_input = false;
        // The last attempt's pull request is still open.
        l.items[0].pr = Some(raum_core::doppel::FixPr {
            number: 4,
            state: "open".into(),
            ..raum_core::doppel::FixPr::default()
        });
        assert!(auto_fix_refusal(&auto, &l, "aa0001", true, false, day * 12).is_some());
        l.items[0].pr.as_mut().unwrap().state = "closed".into();
        assert_eq!(
            auto_fix_refusal(&auto, &l, "aa0001", true, false, day * 12),
            None
        );
        // Only an open card: one claimed meanwhile, or retired by the same
        // look that escalated it, is not fixed again.
        for status in [ItemStatus::Claimed, ItemStatus::Retired] {
            l.items[0].status = status;
            assert!(auto_fix_refusal(&auto, &l, "aa0001", true, false, day * 12).is_some());
        }
        l.items[0].status = ItemStatus::Open;
        l.paused = true;
        assert!(auto_fix_refusal(&auto, &l, "aa0001", true, false, day * 12).is_some());
    }

    #[test]
    fn no_fix_starts_where_fixes_are_switched_off_even_on_a_click() {
        let ask = DoppelConfig {
            enabled: true,
            ..DoppelConfig::default()
        };
        assert_eq!(
            fixes_switched_off(&ask),
            None,
            "fix = ask: a click starts it"
        );
        let off = DoppelConfig {
            enabled: true,
            fix: Autonomy::Off,
            ..DoppelConfig::default()
        };
        assert!(fixes_switched_off(&off).is_some());
        // Off until switched on: nothing starts by default.
        assert!(fixes_switched_off(&DoppelConfig::default()).is_some());
    }

    #[test]
    fn a_started_fix_claims_the_item_for_its_session_and_branch() {
        let mut it = item("aa0001", "x");
        it.recommended = Some(EscalationMode::Fix);
        it.fix_failed_at_ms = 5;
        // A previous attempt's worktree is replaced by the new one.
        it.fix_branch = Some("ada/doppel/x-0000-aa0001".into());
        it.fix_worktree = Some("/old-wt".into());
        it.pr = Some(raum_core::doppel::FixPr {
            number: 3,
            state: "closed".into(),
            ..raum_core::doppel::FixPr::default()
        });
        let mut l = ledger(vec![it]);
        let started = StartedFix {
            started: DoppelFixStarted {
                session_id: "raum-codex-1".into(),
                worktree_path: "/wt".into(),
                branch: "ada/doppel/x-0001-aa0001".into(),
            },
            harness: AgentKind::Codex,
            destination: Some(Destination {
                url: "https://github.com/o/r.git".into(),
                branch: "ada/doppel/x-0001-aa0001".into(),
                base: "main".into(),
            }),
        };
        assert!(mark_fix_started(
            &mut l,
            "aa0001",
            &started,
            FixOrigin::Auto,
            42
        ));
        let i = &l.items[0];
        assert_eq!(i.status, ItemStatus::Claimed);
        assert!(i.dispatched && i.dispatch_auto);
        assert_eq!(i.claimed_by.as_deref(), Some("raum-codex-1"));
        assert_eq!(i.fix_branch.as_deref(), Some("ada/doppel/x-0001-aa0001"));
        // Where to find the work once the session is gone.
        assert_eq!(i.fix_worktree.as_deref(), Some("/wt"));
        assert_eq!((i.dispatched_at_ms, i.fix_failed_at_ms), (42, 0));
        assert_eq!((i.pr.clone(), i.recommended), (None, None));
        // What raum pushes later: the harness, where to and the git
        // directory as it was.
        assert_eq!(i.fix_harness, Some(AgentKind::Codex));
        assert_eq!(i.fix_destination, started.destination);
        assert!(!mark_fix_started(
            &mut l,
            "nosuch",
            &started,
            FixOrigin::User,
            43
        ));
    }

    /// The installed harnesses that can and cannot be kept from pushing.
    fn split_harnesses() -> (Vec<AgentKind>, Vec<AgentKind>) {
        HARNESSES
            .iter()
            .map(|h| h.kind())
            .partition(|k| harness_for(*k).unwrap().capabilities().isolated_worker)
    }

    fn worktree() -> (tempfile::TempDir, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let dirs = worker_git_dirs(
            Path::new("/repo/.git"),
            Path::new("/repo/.git/worktrees/fix"),
        );
        (dir, dirs)
    }

    #[test]
    fn worker_flags_never_include_push_network_or_user_posture() {
        let (wt, dirs) = worktree();
        let (isolated, others) = split_harnesses();
        assert!(!isolated.is_empty(), "some harness can run a fix");
        for kind in isolated {
            let h = harness_for(kind).unwrap();
            let Some(SessionFlags::Only {
                flags,
                unset_env,
                set_env,
            }) = worker_session(FixWorker::Isolated(h), wt.path(), &dirs)
            else {
                panic!("{kind:?} starts with its worker flags only");
            };
            for forbidden in [
                "--dangerously-skip-permissions",
                "bypassPermissions",
                "--dangerously-bypass-approvals-and-sandbox",
                "--yolo",
                "--full-auto",
                "danger-full-access",
                "network_access",
                "Bash(git push",
                "gh pr create",
                "gh pr merge",
            ] {
                assert!(!flags.contains(forbidden), "{forbidden} in {flags}");
            }
            assert_eq!(flags, h.worker_flags(wt.path(), &dirs).unwrap());
            assert_eq!((unset_env, set_env), (WORKER_UNSET_ENV, WORKER_SET_ENV));
        }
        // A harness that cannot be kept from pushing runs a clicked fix as
        // any session the user starts: with their own flags.
        for kind in others {
            assert_eq!(
                worker_session(FixWorker::Visible(kind), wt.path(), &dirs),
                Some(SessionFlags::Own),
                "{kind:?}"
            );
        }
        // The user's own flags never reach an isolated fix session: it
        // starts with `SessionFlags::Only`, whatever their posture is.
        assert_ne!(
            Some(SessionFlags::default()),
            worker_session(
                FixWorker::Isolated(&raum_core::doppel::harness::Codex),
                wt.path(),
                &dirs
            )
        );
    }

    #[test]
    fn a_click_starts_a_fix_on_every_harness() {
        let (isolated, _) = split_harnesses();
        let all: Vec<AgentKind> = HARNESSES.iter().map(|h| h.kind()).collect();
        // `start_fix` is the one place a fix session starts; `dispatch_fix`
        // (a click) and `spawn_auto_fix` both reach it.
        let source = include_str!("dispatch.rs");
        let launch = ["spawn_", "background("].concat();
        assert_eq!(source.matches(launch.as_str()).count(), 1);
        let start = ["start_fix(", "app, &svc"].concat();
        assert_eq!(source.matches(start.as_str()).count(), 1);
        for kind in all.iter().copied() {
            // Whatever else is installed: the project's own harness runs it.
            for installed in [all.clone(), vec![kind]] {
                let worker = worker_for(FixOrigin::User, Some(kind), &installed).unwrap();
                assert_eq!(worker.kind(), kind);
                // Isolated, and so published by raum, exactly where the
                // harness can be kept from pushing; else an ordinary session.
                assert_eq!(
                    matches!(worker, FixWorker::Isolated(_)),
                    isolated.contains(&kind),
                    "{kind:?}"
                );
            }
        }
        // No harness installed: nothing to start on.
        assert!(worker_for(FixOrigin::User, None, &all).is_none());
    }

    #[test]
    fn doppel_starts_a_fix_on_its_own_only_on_an_isolated_harness() {
        let (isolated, others) = split_harnesses();
        let all: Vec<AgentKind> = HARNESSES.iter().map(|h| h.kind()).collect();
        // With an isolatable harness installed, it runs there, whatever the
        // project's own harness is.
        for project in all.iter().copied().map(Some).chain([None]) {
            let worker = worker_for(FixOrigin::Auto, project, &all).unwrap();
            assert!(matches!(worker, FixWorker::Isolated(_)));
            assert!(isolated.contains(&worker.kind()));
        }
        let l = ledger(vec![item("aa0001", "x")]);
        let auto = DoppelConfig {
            enabled: true,
            fix: Autonomy::Auto,
            ..DoppelConfig::default()
        };
        assert_eq!(
            auto_fix_refusal(&auto, &l, "aa0001", true, false, DAY_MS * 10),
            None
        );
        // Without one it starts nothing, on every project harness, and the
        // card keeps the fix as a recommendation for a click.
        for project in all.iter().copied().map(Some).chain([None]) {
            assert!(worker_for(FixOrigin::Auto, project, &others).is_none());
        }
        assert_eq!(
            auto_fix_refusal(&auto, &l, "aa0001", false, false, DAY_MS * 10),
            Some(NO_ISOLATED_WORKER)
        );
    }

    #[test]
    fn a_fix_raum_does_not_publish_says_so() {
        assert_eq!(
            FIX_NOT_PUBLISHED,
            " It runs with your own agent settings, so raum does not push it: push the branch \
             yourself when it is done."
        );
        // "What the agent will be told" shows the brief a session gets; it
        // never tells the session to push.
        let it = item("aa0001", "Bump lodash");
        let l = ledger(vec![it.clone()]);
        assert_eq!(prompt_for(&l, "aa0001").unwrap(), fix_prompt(&it, &l));
        assert!(
            prompt_for(&l, "aa0001")
                .unwrap()
                .contains("raum pushes your commit after you are done")
        );
    }

    #[test]
    fn the_worker_env_unsets_credentials() {
        let prefix =
            crate::commands::terminal::background::env_prefix(WORKER_UNSET_ENV, WORKER_SET_ENV);
        assert_eq!(
            prefix,
            "env -u 'SSH_AUTH_SOCK' -u 'GH_TOKEN' -u 'GITHUB_TOKEN' -u 'GH_ENTERPRISE_TOKEN' \
             -u 'GIT_ASKPASS' -u 'SSH_ASKPASS' 'GIT_TERMINAL_PROMPT=0' "
        );
        // What a session started behind it sees.
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("{prefix}env"))
            .env("SSH_AUTH_SOCK", "/tmp/agent.sock")
            .env("GH_TOKEN", "ghp_secret")
            .env("GITHUB_TOKEN", "ghs_secret")
            .env("GIT_ASKPASS", "/bin/askpass")
            .env("KEPT", "yes")
            .output()
            .unwrap();
        let env = String::from_utf8_lossy(&out.stdout);
        for gone in WORKER_UNSET_ENV {
            assert!(!env.contains(&format!("{gone}=")), "{gone}: {env}");
        }
        assert!(env.contains("GIT_TERMINAL_PROMPT=0\n"));
        assert!(env.contains("KEPT=yes\n"));
        assert_eq!(
            crate::commands::terminal::background::env_prefix(&[], &[]),
            ""
        );
    }

    #[test]
    fn the_prompt_is_never_swallowed_by_a_tool_list() {
        // The worker's flags end in values, never a bare list-taking flag:
        // the prompt after them stays a prompt.
        let (wt, dirs) = worktree();
        for kind in split_harnesses().0 {
            let flags = harness_for(kind).unwrap().worker_flags(wt.path(), &dirs);
            let cmd = harness_launch_command_with_prompt_and_override(
                kind,
                flags.as_deref(),
                None,
                Some("fix it"),
                None,
            )
            .unwrap();
            assert!(cmd.ends_with(" 'fix it'"), "{cmd}");
            let before = cmd.trim_end_matches(" 'fix it'");
            let last = before.split_whitespace().last().unwrap();
            assert!(!last.starts_with('-'), "{cmd}");
        }
    }
}
