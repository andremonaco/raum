//! Pull-request poll service: one batched read per repository.
//!
//! A sibling of `worktree/status_service.rs` in its contract: the frontend
//! pushes the full set of worktree paths it currently displays
//! (`github_pr_subscribe`), the service reconciles against that set, and a
//! `github-pr-changed` event is emitted per path only when its value actually
//! differs from the last one sent — a newly subscribed path always gets one.
//! Set reconciliation rather than refcounts means backend state cannot drift
//! from the UI across remounts.
//!
//! Paths are grouped by repository (the main worktree's root) and each
//! repository runs one poll task. A read resolves every subscribed worktree's
//! branch locally and asks GitHub for all of their pull requests in a single
//! `gh api graphql` call ([`super::pr_batch`]), so ten worktrees cost one
//! process per tick, not ten.
//!
//! * **The tick is adaptive.** GitHub offers no client push channel, so this
//!   polls — but only as fast as the state warrants: a repository is re-read
//!   every 10 s while any of its PRs has a check running, every 90 s while an
//!   open PR is settled, every 5 minutes when no branch has a PR. Ticks carry
//!   ±10 % jitter. Unfocused windows poll not at all.
//! * **A second event, `github-pr-transition`,** fires when a path's PR
//!   crosses a notification-worthy edge (checks turned green, checks broke, a
//!   review landed, the PR got merged) — only between two sightings of the
//!   same pull request, never across a branch switch.
//! * **Unavailable repositories cost nothing.** Without an `origin` on a host
//!   `gh` is logged into, every path emits one `available: false` event and no
//!   `gh` runs.
//! * **Setups the batch does not model keep `gh pr view`.** Such a worktree
//!   (see [`super::pr_batch::Lookup::Delegate`]) is read on its own, on its
//!   own tick, exactly as before.
//!
//! A push is followed for a short while regardless of focus (see
//! [`PUSH_FOLLOW_TICKS`]): the pull request an agent opens right after pushing
//! must be seen — and handed to the review gate — even when nobody is looking
//! at the window.
//!
//! Immediate re-reads come from window focus (skipped while the last read is
//! younger than [`pace::FOCUS_FRESHNESS`]), the git watcher's remote-ref pulse
//! (someone pushed) and branch switches, a merge, the review gate, and a
//! change in `gh`'s login state. A failed read backs off exponentially; a rate
//! limit pauses every poller at once ([`gh::paused_for`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{Emitter, Manager};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use super::gh;
use super::pace::{self, Trigger};
use super::pr_batch::{self, GqlPr, Lookup, MAX_HEADS_PER_QUERY, MERGE_INFO_ACCEPT};
use super::types::{
    CheckBucket, PrChangedPayload, PrTransitionKind, PrTransitionPayload, PullRequest, RawPr,
};
use crate::commands::worktree::main_repo_root;
use crate::state::AppHandleState;

/// Trigger bursts coalesce into one read within this window.
const DEBOUNCE: Duration = Duration::from_millis(200);

/// Any check queued or in progress: the state the user is actually waiting on.
pub(super) const TICK_HOT: Duration = Duration::from_secs(10);

/// Open PR, every check settled. Catches reviews and merges from elsewhere.
pub(super) const TICK_SETTLED: Duration = Duration::from_secs(90);

/// No PR for this branch (yet), or no GitHub remote at all.
pub(super) const TICK_IDLE: Duration = Duration::from_secs(300);

/// The fields `gh pr view` has to return to build a [`PullRequest`]; the
/// batched query asks for the same ones.
const PR_VIEW_FIELDS: &str = "number,title,url,state,isDraft,author,baseRefName,headRefName,\
headRefOid,reviewDecision,mergeable,mergeStateStatus,statusCheckRollup,commits,updatedAt";

/// How many [`TICK_HOT`] re-reads follow a push, focused or not. A push is
/// what precedes `gh pr create` and what moves an open PR's head, and GitHub
/// shows neither instantly; a minute of fast polling catches both. The follow
/// ends early for a path as soon as its PR state changes.
pub(super) const PUSH_FOLLOW_TICKS: u8 = 6;

/// One repository's poll task: keyed by the main worktree's root, or — for a
/// path whose root cannot be resolved — by the path itself, polling alone.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RepoKey {
    Root(PathBuf),
    Lone(String),
}

#[derive(Debug)]
enum Msg {
    /// The full set of this repository's subscribed paths.
    Paths(BTreeSet<String>),
    Wake(Trigger),
}

#[derive(Debug)]
struct RepoEntry {
    /// Main-repo root. Remote-ref pulses carry a project root; only the
    /// repository it names re-reads. `None` (a lone path) falls open, exactly
    /// like the status service.
    root: Option<PathBuf>,
    paths: BTreeSet<String>,
    tx: mpsc::UnboundedSender<Msg>,
    task: tauri::async_runtime::JoinHandle<()>,
}

impl RepoEntry {
    fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
    }
}

#[derive(Debug)]
struct ServiceInner {
    app: tauri::AppHandle,
    repos: Mutex<HashMap<RepoKey, RepoEntry>>,
    /// Main-window focus. Ticks are skipped while unfocused; regaining focus
    /// triggers a catch-up across every repository.
    focused: AtomicBool,
}

/// Cheap-to-clone handle stored on [`AppHandleState`]. Constructed once in
/// Tauri `.setup` (it needs an `AppHandle` to emit events).
#[derive(Debug, Clone)]
pub struct GithubPrService {
    inner: Arc<ServiceInner>,
}

impl GithubPrService {
    pub fn new(app: tauri::AppHandle) -> Self {
        Self {
            inner: Arc::new(ServiceInner {
                app,
                repos: Mutex::new(HashMap::new()),
                focused: AtomicBool::new(true),
            }),
        }
    }

    /// Declarative subscription set: `paths` is the FULL set of worktree paths
    /// the UI currently displays. A repository with new paths starts polling
    /// (or tells its task, which seeds them with an always-emitted value); a
    /// repository with no paths left stops; a task that died is respawned.
    /// Idempotent, so the frontend can re-push an unchanged set purely to
    /// self-heal.
    pub fn set_subscriptions(&self, paths: Vec<String>) {
        let Ok(mut repos) = self.inner.repos.lock() else {
            warn!("github_pr: repos mutex poisoned");
            return;
        };
        // Where each known path belongs: a re-push costs no filesystem reads.
        let known: HashMap<String, RepoKey> = repos
            .iter()
            .flat_map(|(key, entry)| entry.paths.iter().map(|p| (p.clone(), key.clone())))
            .collect();
        let mut wanted: HashMap<RepoKey, BTreeSet<String>> = HashMap::new();
        for path in paths.into_iter().filter(|p| !p.is_empty()) {
            let key = known.get(&path).cloned().unwrap_or_else(|| repo_key(&path));
            wanted.entry(key).or_default().insert(path);
        }

        let mut changed = false;
        let mut respawned = 0usize;
        repos.retain(|key, entry| {
            let Some(paths) = wanted.get(key) else {
                entry.task.abort();
                changed = true;
                return false;
            };
            // A poll task only ends if it panicked (Tokio swallows the error).
            // Dropping the stale entry lets the loop below respawn it instead
            // of freezing these paths' chips forever.
            if entry.task.inner().is_finished() {
                warn!(?key, "github_pr: poll task ended unexpectedly; respawning");
                respawned += 1;
                return false;
            }
            if entry.paths != *paths {
                entry.paths.clone_from(paths);
                entry.send(Msg::Paths(paths.clone()));
                changed = true;
            }
            true
        });
        let mut started = 0usize;
        for (key, paths) in wanted {
            if repos.contains_key(&key) {
                continue;
            }
            let entry = spawn_repo(self.inner.clone(), &key, paths);
            repos.insert(key, entry);
            started += 1;
        }
        if changed || started > 0 || respawned > 0 {
            let subscribed: usize = repos.values().map(|e| e.paths.len()).sum();
            info!(
                subscribed,
                repos = repos.len(),
                started,
                respawned,
                "github_pr: reconciled subscriptions",
            );
        }
    }

    fn wake(&self, pick: impl Fn(&RepoEntry) -> bool, trigger: Trigger) {
        let Ok(repos) = self.inner.repos.lock() else {
            return;
        };
        for entry in repos.values().filter(|entry| pick(entry)) {
            entry.send(Msg::Wake(trigger));
        }
    }

    /// Debounced refresh nudge for the repository `path` belongs to. No-op
    /// when the path isn't subscribed — there is no chip to update.
    pub fn trigger(&self, path: &str) {
        self.wake(|entry| entry.paths.contains(path), Trigger::Nudge);
    }

    /// Re-read every repository matching `repo_root`. A named repo is the git
    /// watcher reporting a push, which is then followed (see
    /// [`PUSH_FOLLOW_TICKS`]); no repo is the catch-all nudge (settings
    /// changed). Entries whose own root is unknown always fire; a spurious
    /// debounced read is cheaper than a chip that never updates.
    pub fn trigger_project(&self, repo_root: Option<&Path>) {
        let trigger = if repo_root.is_some() {
            Trigger::Push
        } else {
            Trigger::Nudge
        };
        self.wake(|entry| belongs(repo_root, entry.root.as_deref()), trigger);
    }

    /// A worktree of `repo_root` switched branch: re-read once, no push-follow.
    /// Matching falls open exactly like [`Self::trigger_project`].
    pub fn branch_changed(&self, repo_root: Option<&Path>) {
        self.wake(
            |entry| belongs(repo_root, entry.root.as_deref()),
            Trigger::Nudge,
        );
    }

    /// Record main-window focus. Gaining it triggers a catch-up across every
    /// repository whose last read is not fresh; losing it pauses the ticks.
    pub fn set_focused(&self, focused: bool) {
        self.inner.focused.store(focused, Ordering::Relaxed);
        if focused {
            self.wake(|_| true, Trigger::Focus);
        }
    }
}

/// True when a pulse for `want` concerns a repository rooted at `have`.
/// Either side unknown falls open.
fn belongs(want: Option<&Path>, have: Option<&Path>) -> bool {
    match (want, have) {
        (Some(want), Some(have)) => want == have,
        _ => true,
    }
}

fn repo_key(path: &str) -> RepoKey {
    main_repo_root(Path::new(path)).map_or_else(|| RepoKey::Lone(path.to_string()), RepoKey::Root)
}

/// How long to wait before the next read of a path, from the state we just
/// cached.
pub(super) fn tick_for(available: bool, pr: Option<&PullRequest>) -> Duration {
    match pr {
        _ if !available => TICK_IDLE,
        Some(pr) if pr.rollup == CheckBucket::Pending => TICK_HOT,
        Some(_) => TICK_SETTLED,
        None => TICK_IDLE,
    }
}

/// The notification-worthy edges between two consecutive sightings of the
/// same pull request. Several can cross at once (a green run plus an approval
/// arriving in the same tick), so this returns all of them. Two different
/// pull requests — the worktree switched branch — have no edges between them.
pub(super) fn transitions(prev: &PullRequest, next: &PullRequest) -> Vec<PrTransitionKind> {
    use CheckBucket::{Fail, Pass, Pending};
    let mut kinds = Vec::new();
    if prev.number != next.number {
        return kinds;
    }
    if prev.rollup == Pending && next.rollup == Pass {
        kinds.push(PrTransitionKind::ChecksPassed);
    }
    if prev.rollup != Fail && next.rollup == Fail {
        kinds.push(PrTransitionKind::ChecksFailed);
    }
    let was = prev.review_decision.as_deref().unwrap_or_default();
    let now = next.review_decision.as_deref().unwrap_or_default();
    if was != "APPROVED" && now == "APPROVED" {
        kinds.push(PrTransitionKind::ReviewApproved);
    }
    if was != "CHANGES_REQUESTED" && now == "CHANGES_REQUESTED" {
        kinds.push(PrTransitionKind::ChangesRequested);
    }
    if prev.state == "OPEN" && next.state == "MERGED" {
        kinds.push(PrTransitionKind::Merged);
    }
    kinds
}

/// One step of following a push: while re-reads are owed and the PR state has
/// not moved yet, the next read comes at [`TICK_HOT`] at the latest. Once it
/// has moved, what the push caused is on screen and the normal tick resumes.
pub(super) fn follow_push(follow: u8, changed: bool, tick: Duration) -> (u8, Duration) {
    if follow == 0 || changed {
        (0, tick)
    } else {
        (follow - 1, tick.min(TICK_HOT))
    }
}

/// The pull request of the branch checked out at `path`, if it has one, read
/// with `gh pr view` — the one-off path (the gate's manual actions) and the
/// fallback for worktrees the batch does not model.
pub(super) async fn fetch_pr(path: &str) -> Result<Option<PullRequest>, String> {
    read_pr(Path::new(path), None).await
}

pub(super) async fn read_pr(
    cwd: &Path,
    selector: Option<&str>,
) -> Result<Option<PullRequest>, String> {
    let mut args = vec!["pr", "view"];
    args.extend(selector);
    args.extend(["--json", PR_VIEW_FIELDS]);
    let raw: Option<RawPr> = gh::json(cwd, &args).await?;
    Ok(raw.map(RawPr::into_pull_request))
}

/// One batched query for `heads` (branch, base filter) of the repository at
/// `anchor`.
async fn fetch_batch(
    anchor: &str,
    remote: &gh::Remote,
    heads: &[Head],
) -> Result<pr_batch::BatchAnswer, String> {
    let query = format!("query={}", pr_batch::batch_query(heads.len()));
    let owner = format!("owner={}", remote.owner);
    let repo = format!("repo={}", remote.repo);
    let vars: Vec<String> = heads
        .iter()
        .enumerate()
        .map(|(i, (head, _))| format!("h{i}={head}"))
        .collect();
    let mut args = vec![
        "api",
        "graphql",
        "--hostname",
        remote.host.as_str(),
        "-H",
        MERGE_INFO_ACCEPT,
        "-f",
        query.as_str(),
        "-f",
        owner.as_str(),
        "-f",
        repo.as_str(),
    ];
    for var in &vars {
        args.extend(["-f", var.as_str()]);
    }
    let out = gh::run(Path::new(anchor), &args).await?;
    if !out.ok {
        return Err(if out.stderr.is_empty() {
            "gh api graphql failed".to_string()
        } else {
            out.stderr
        });
    }
    pr_batch::parse_batch(&out.stdout, heads.len())
}

/* ---------- the per-repository task ---------- */

fn spawn_repo(inner: Arc<ServiceInner>, key: &RepoKey, paths: BTreeSet<String>) -> RepoEntry {
    let (root, anchor) = match key {
        RepoKey::Root(root) => (Some(root.clone()), root.to_string_lossy().into_owned()),
        RepoKey::Lone(path) => (None, path.clone()),
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let poller = RepoPoller {
        inner,
        anchor,
        origin: None,
        paths: paths.iter().map(|p| (p.clone(), PathPoll::new())).collect(),
        batch: Schedule::now(),
        last_ok: None,
    };
    let task = tauri::async_runtime::spawn(poller.run(rx));
    RepoEntry {
        root,
        paths,
        tx,
        task,
    }
}

/// When one unit of polling — the batched query, or one delegated path —
/// reads next.
#[derive(Debug, Clone, Copy)]
struct Schedule {
    due: Instant,
    /// The tick that set `due`. A wake that skips the read (window unfocused)
    /// waits this long again.
    tick: Duration,
    /// Consecutive failed reads.
    failures: u32,
}

impl Schedule {
    fn now() -> Self {
        Self {
            due: Instant::now(),
            tick: TICK_IDLE,
            failures: 0,
        }
    }

    fn set(&mut self, tick: Duration) {
        self.tick = tick;
        self.due = Instant::now() + pace::jitter(tick);
    }

    fn is_due(&self, now: Instant) -> bool {
        self.due <= now
    }

    /// Not read although due: try again a tick from now.
    fn skip(&mut self, now: Instant) {
        if self.is_due(now) {
            self.due = now + pace::jitter(self.tick);
        }
    }

    fn postpone(&mut self, until: Instant) {
        self.due = self.due.max(until);
    }

    fn record(&mut self, failed: bool) {
        self.failures = if failed {
            self.failures.saturating_add(1)
        } else {
            0
        };
    }
}

#[derive(Debug)]
struct PathPoll {
    /// Last value emitted for the path. `None` until its seed went out.
    cached: Option<(bool, Option<PullRequest>)>,
    /// Hot re-reads still owed to the last push.
    follow: u8,
    /// Read with its own `gh pr view` instead of in the batch.
    delegated: bool,
    /// Its own schedule, used while delegated.
    own: Schedule,
}

impl PathPoll {
    fn new() -> Self {
        Self {
            cached: None,
            follow: 0,
            delegated: false,
            own: Schedule::now(),
        }
    }
}

/// Why the task woke since its last read.
#[derive(Debug, Default, Clone, Copy)]
struct Wake {
    focus: bool,
    /// Nudge, push, login change: read everything now.
    explicit: bool,
}

/// What one path's read produced: `(available, pr)`, or why it failed.
type Outcome = Result<(bool, Option<PullRequest>), String>;

/// A batched branch: its name and the base it must merge into, if the branch
/// names one.
type Head = (String, Option<String>);

/// What one read covers, sorted by how each path is answered.
#[derive(Default)]
struct ReadPlan {
    read_batch: bool,
    /// Paths answered by the batched query.
    batched: Vec<(String, Head)>,
    /// Delegated paths read with their own `gh pr view`.
    own: Vec<String>,
    /// Paths answered without GitHub (detached, unreadable).
    local: Vec<(String, Outcome)>,
}

struct RepoPoller {
    inner: Arc<ServiceInner>,
    /// Where repository-wide git commands run: the main root, or the lone path.
    anchor: String,
    /// `origin`, once resolved. `None` resolves again before the next read —
    /// until it exists, and after every change in `gh`'s login state.
    origin: Option<gh::Remote>,
    paths: BTreeMap<String, PathPoll>,
    /// The batched query; every path that is not delegated rides along.
    batch: Schedule,
    /// The last read in which nothing failed. Focus wakes inside
    /// [`pace::FOCUS_FRESHNESS`] of it are skipped.
    last_ok: Option<Instant>,
}

impl RepoPoller {
    async fn run(mut self, mut rx: mpsc::UnboundedReceiver<Msg>) {
        let mut auth = gh::auth_changes();
        let mut wake = Wake::default();
        loop {
            self.read(wake).await;
            wake = Wake::default();
            tokio::select! {
                msg = rx.recv() => match msg {
                    Some(msg) => self.absorb(msg, &mut wake),
                    None => return,
                },
                changed = auth.changed() => if changed.is_ok() {
                    // Logged in or out: resolve again and re-read.
                    self.origin = None;
                    wake.explicit = true;
                },
                () = tokio::time::sleep_until(self.next_due()) => {}
            }
            // Coalesce the burst that usually follows (a pulse per pushed ref,
            // a focus plus a subscription push) into one read.
            let quiet = Instant::now() + DEBOUNCE;
            loop {
                tokio::select! {
                    msg = rx.recv() => match msg {
                        Some(msg) => self.absorb(msg, &mut wake),
                        None => return,
                    },
                    () = tokio::time::sleep_until(quiet) => break,
                }
            }
        }
    }

    fn absorb(&mut self, msg: Msg, wake: &mut Wake) {
        match msg {
            Msg::Paths(paths) => {
                self.paths.retain(|path, _| paths.contains(path));
                for path in paths {
                    self.paths.entry(path).or_insert_with(PathPoll::new);
                }
            }
            Msg::Wake(Trigger::Focus) => wake.focus = true,
            Msg::Wake(Trigger::Nudge) => wake.explicit = true,
            Msg::Wake(Trigger::Push) => {
                wake.explicit = true;
                for path in self.paths.values_mut() {
                    path.follow = PUSH_FOLLOW_TICKS;
                }
            }
        }
    }

    fn next_due(&self) -> Instant {
        self.paths
            .values()
            .filter(|p| p.delegated)
            .map(|p| p.own.due)
            .fold(self.batch.due, Instant::min)
    }

    /// Read whatever is due (or everything, for an explicit wake), emit what
    /// changed and schedule the next read.
    async fn read(&mut self, wake: Wake) {
        let now = Instant::now();
        if let Some(left) = gh::paused_for() {
            self.hold_off(now + pace::jitter(left));
            return;
        }
        let (read_batch, read_own) = self.due(wake, now);
        if !read_batch && read_own.is_empty() {
            self.reschedule_overdue(now);
            return;
        }

        if self.origin.is_none() {
            self.origin = gh::origin_remote(&self.anchor).await;
        }
        let remote = match &self.origin {
            Some(remote) if gh::authorised(remote).await => remote.clone(),
            _ => {
                self.settle_unavailable().await;
                return;
            }
        };

        let plan = self.plan(read_batch, &read_own).await;
        let read_batch = plan.read_batch;
        let mut outcomes = plan.local;
        let batch_failed = self
            .read_batched(&remote, plan.batched, &mut outcomes)
            .await;
        for name in plan.own {
            let outcome = read_alone(&name).await;
            outcomes.push((name, outcome));
        }
        if read_batch {
            self.batch.record(batch_failed);
        }
        self.apply(outcomes, read_batch, &remote).await;
        self.reschedule_overdue(Instant::now());
    }

    /// Whether the batch is due, and which delegated paths are. A unit reads
    /// when asked to, when it has a path still waiting for its seed, or when
    /// its tick came — while the window is focused or a push is being
    /// followed. A focus wake right after a read has nothing new to show.
    fn due(&self, wake: Wake, now: Instant) -> (bool, BTreeSet<String>) {
        let focused = self.inner.focused.load(Ordering::Relaxed);
        let everything = wake.explicit
            || (wake.focus && !pace::focus_is_fresh(self.last_ok.map(|t| t.elapsed())));
        let wanted = |due: bool, following: bool, unseeded: bool| {
            everything || unseeded || (due && (focused || following))
        };
        let read_batch = wanted(
            self.batch.is_due(now),
            self.paths.values().any(|p| !p.delegated && p.follow > 0),
            self.paths
                .values()
                .any(|p| !p.delegated && p.cached.is_none()),
        );
        let read_own = self
            .paths
            .iter()
            .filter(|(_, p)| {
                p.delegated && wanted(p.own.is_due(now), p.follow > 0, p.cached.is_none())
            })
            .map(|(path, _)| path.clone())
            .collect();
        (read_batch, read_own)
    }

    /// Look every path's branch up afresh — branches move between reads — and
    /// sort the paths into what this read covers.
    async fn plan(&mut self, read_batch: bool, read_own: &BTreeSet<String>) -> ReadPlan {
        let names: Vec<String> = self.paths.keys().cloned().collect();
        let count = names.len();
        let lookups = {
            let anchor = self.anchor.clone();
            let names = names.clone();
            tokio::task::spawn_blocking(move || pr_batch::plan_lookups(&anchor, &names))
                .await
                .unwrap_or_else(|_| vec![Lookup::Delegate; count])
        };
        let mut plan = ReadPlan {
            read_batch,
            ..ReadPlan::default()
        };
        let mut was_delegated = Vec::with_capacity(count);
        for (name, lookup) in names.iter().zip(&lookups) {
            let state = self.paths.get_mut(name);
            was_delegated.push(state.as_ref().is_some_and(|s| s.delegated));
            if let Some(state) = state {
                state.delegated = *lookup == Lookup::Delegate;
                // Its own turn came, but it rides the batch now.
                if !state.delegated && read_own.contains(name) {
                    plan.read_batch = true;
                }
            }
        }
        for ((name, lookup), was) in names.into_iter().zip(lookups).zip(was_delegated) {
            match lookup {
                // Due on its own, or due with the batch it just left.
                Lookup::Delegate if read_own.contains(&name) || (plan.read_batch && !was) => {
                    plan.own.push(name);
                }
                Lookup::Delegate => {}
                _ if !plan.read_batch => {}
                Lookup::Batch { head, base } => plan.batched.push((name, (head, base))),
                Lookup::Detached => plan.local.push((name, Ok((true, None)))),
                Lookup::Unreadable => plan.local.push((name, Ok((false, None)))),
            }
        }
        plan
    }

    /// Ask GitHub for every batched path's PR — one query per
    /// [`MAX_HEADS_PER_QUERY`] distinct branches — and push the outcomes.
    /// True when a query failed.
    async fn read_batched(
        &self,
        remote: &gh::Remote,
        batched: Vec<(String, Head)>,
        outcomes: &mut Vec<(String, Outcome)>,
    ) -> bool {
        let mut heads: Vec<Head> = Vec::new();
        for (_, head) in &batched {
            if !heads.contains(head) {
                heads.push(head.clone());
            }
        }
        let mut found: HashMap<Head, Result<Option<GqlPr>, String>> = HashMap::new();
        for chunk in heads.chunks(MAX_HEADS_PER_QUERY) {
            debug!(repo = %self.anchor, heads = chunk.len(), "github_pr: batched read");
            match fetch_batch(&self.anchor, remote, chunk).await {
                Ok(answer) => {
                    for ((head, base), candidates) in chunk.iter().zip(answer.heads) {
                        let pr = pr_batch::select_pr(
                            candidates,
                            head,
                            base.as_deref(),
                            answer.default_branch.as_deref(),
                        );
                        found.insert((head.clone(), base.clone()), Ok(pr));
                    }
                }
                Err(e) => {
                    for head in chunk {
                        found.insert(head.clone(), Err(e.clone()));
                    }
                }
            }
        }
        let mut failed = false;
        for (name, head) in batched {
            let outcome = match found.get(&head).cloned() {
                // More checks than one page: gh pr view pages through them.
                Some(Ok(Some(pr))) if pr.checks_truncated() => read_alone(&name).await,
                Some(Ok(pr)) => Ok((true, pr.map(GqlPr::into_pull_request))),
                Some(Err(e)) => {
                    failed = true;
                    Err(e)
                }
                None => Ok((true, None)),
            };
            outcomes.push((name, outcome));
        }
        failed
    }

    /// Settle every outcome and schedule the units that were read.
    async fn apply(
        &mut self,
        outcomes: Vec<(String, Outcome)>,
        read_batch: bool,
        remote: &gh::Remote,
    ) {
        let all_ok = outcomes.iter().all(|(_, outcome)| outcome.is_ok());
        let mut batch_tick: Option<Duration> = None;
        for (name, outcome) in outcomes {
            let Some(state) = self.paths.get_mut(&name) else {
                continue;
            };
            let failures = if state.delegated {
                state.own.record(outcome.is_err());
                state.own.failures
            } else {
                self.batch.failures
            };
            let tick = settle(&self.inner, &name, state, outcome, Some(remote), failures).await;
            if state.delegated {
                state.own.set(tick);
            } else {
                batch_tick = Some(batch_tick.map_or(tick, |t| t.min(tick)));
            }
        }
        if read_batch {
            self.batch.set(batch_tick.unwrap_or(TICK_IDLE));
        }
        if all_ok {
            self.last_ok = Some(Instant::now());
        }
    }

    /// No GitHub here, or `gh` is not logged into its host: one quiet answer
    /// for every path, and nothing spawned.
    async fn settle_unavailable(&mut self) {
        let mut tick = TICK_IDLE;
        for (name, state) in &mut self.paths {
            state.delegated = false;
            let path_tick = settle(&self.inner, name, state, Ok((false, None)), None, 0).await;
            tick = tick.min(path_tick);
        }
        self.batch.record(false);
        self.batch.set(tick);
        self.last_ok = Some(Instant::now());
    }

    /// Rate limited: nobody calls GitHub until `until`. A new path still gets
    /// its seed so its row is not left waiting; the real value follows.
    fn hold_off(&mut self, until: Instant) {
        for (name, state) in &mut self.paths {
            if state.cached.is_none() {
                emit_changed(&self.inner, name, false, None);
                state.cached = Some((false, None));
            }
            state.own.postpone(until);
        }
        self.batch.postpone(until);
    }

    fn reschedule_overdue(&mut self, now: Instant) {
        self.batch.skip(now);
        for state in self.paths.values_mut().filter(|p| p.delegated) {
            state.own.skip(now);
        }
    }
}

/// One `gh pr view` for a path the batch does not cover.
async fn read_alone(path: &str) -> Outcome {
    fetch_pr(path).await.map(|pr| (true, pr))
}

/// Fold one path's outcome into its state: emit on diff, emit any transition
/// edges, hand the PR to the review gate, and return the tick its state
/// warrants (`failures` is its unit's failure streak).
async fn settle(
    inner: &Arc<ServiceInner>,
    path: &str,
    state: &mut PathPoll,
    outcome: Outcome,
    remote: Option<&gh::Remote>,
    failures: u32,
) -> Duration {
    let (available, pr) = match outcome {
        Ok(value) => value,
        Err(e) => {
            warn!(path = %path, error = %e, "github_pr: refresh failed");
            // Nothing emitted yet: seed the UI as "no GitHub here" rather than
            // leaving it waiting forever. A later success corrects it.
            if state.cached.is_none() {
                emit_changed(inner, path, false, None);
                state.cached = Some((false, None));
            }
            let (follow, tick) = follow_push(state.follow, false, pace::error_backoff(failures));
            state.follow = follow;
            return tick;
        }
    };

    // First value always emits (seeds the UI); afterwards only diffs do.
    let changed = state.cached.as_ref() != Some(&(available, pr.clone()));
    if changed {
        debug!(path = %path, available, has_pr = pr.is_some(), "github_pr: changed");
        emit_changed(inner, path, available, pr.clone());
    }
    if let (Some((_, Some(prev))), Some(next)) = (state.cached.as_ref(), pr.as_ref()) {
        for kind in transitions(prev, next) {
            let payload = PrTransitionPayload {
                path: path.to_string(),
                kind,
                pr: next.clone(),
            };
            if let Err(e) = inner.app.emit("github-pr-transition", payload) {
                warn!(path = %path, error = %e, "github-pr-transition emit failed");
            }
        }
    }
    // Every sighting of a pull request goes past the review gate, which
    // decides on its own whether there is anything to do.
    if let (Some(pr), Some(remote)) = (pr.as_ref(), remote)
        && let Some(app_state) = inner.app.try_state::<AppHandleState>()
        && let Some(gate) = super::review_gate::service_handle(&app_state)
    {
        gate.observe(path, remote, pr).await;
    }
    let (follow, tick) = follow_push(state.follow, changed, tick_for(available, pr.as_ref()));
    state.follow = follow;
    state.cached = Some((available, pr));
    tick
}

fn emit_changed(inner: &Arc<ServiceInner>, path: &str, available: bool, pr: Option<PullRequest>) {
    let payload = PrChangedPayload {
        path: path.to_string(),
        pr,
        available,
    };
    if let Err(e) = inner.app.emit("github-pr-changed", payload) {
        warn!(path = %path, error = %e, "github-pr-changed emit failed");
    }
}

/// Fetch the service handle off managed state without holding the guard.
pub(crate) fn service_handle(state: &AppHandleState) -> Option<GithubPrService> {
    state.github_pr.lock().ok().and_then(|guard| guard.clone())
}

/// Declarative subscription endpoint — see
/// [`GithubPrService::set_subscriptions`].
#[tauri::command]
pub fn github_pr_subscribe(
    state: tauri::State<'_, AppHandleState>,
    paths: Vec<String>,
) -> Result<(), String> {
    if let Some(svc) = service_handle(&state) {
        svc.set_subscriptions(paths);
    }
    Ok(())
}
