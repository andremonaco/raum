//! raum's publisher against a real repository, a linked worktree for the
//! fix and a local bare repository as its remote. Nothing leaves the
//! machine: the only remotes are the bare fixtures.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use raum_core::agent::{AgentKind, SessionId};
use raum_core::agent_state::PromptUpdated;
use raum_core::config::{Autonomy, DoppelConfig, TrackedSession};
use raum_core::doppel::duty::publish as hold;
use raum_core::doppel::ledger::claim_marker;
use raum_core::doppel::publish::{self as rules, Destination};
use raum_core::doppel::{DoppelItem, Duty, DutyFilter, ItemStatus, ThreadRole};
use raum_core::provenance::PromptAuthor;

use super::*;
use crate::commands::doppel::dispatch::auto_fix_refusal;
use crate::commands::github::review_gate::{ReviewerRun, ReviewerStatus, pre_pr_key};

const SLUG: &str = "p";
const ITEM: &str = "aa0001";
const BRANCH: &str = "doppel/fix-cache-aa0001";
const SESSION: &str = "raum-codex-1";

/// Hold the lock the tests that empty `PATH` hold: the publisher and these
/// fixtures run `git` by name.
fn path_lock() -> std::sync::MutexGuard<'static, ()> {
    crate::commands::agent::tests::ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn block_on<F: Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

/// The review gate and `gh`, as a test sets them.
#[derive(Default)]
struct Env {
    off: bool,
    /// `[doppel] push`; `ask` by default.
    push: Autonomy,
    record: Mutex<Option<ReviewGate>>,
    requested: Mutex<Vec<String>>,
    prs: Mutex<Vec<String>>,
}

impl Env {
    fn with(record: ReviewGate) -> Self {
        let env = Self::default();
        env.set(record);
        env
    }
    /// The developer let doppel push on its own here.
    fn auto(record: ReviewGate) -> Self {
        Self {
            push: Autonomy::Auto,
            ..Self::with(record)
        }
    }
    fn set(&self, record: ReviewGate) {
        *self.record.lock().unwrap() = Some(record);
    }
    fn requested(&self) -> Vec<String> {
        self.requested.lock().unwrap().clone()
    }
    fn prs(&self) -> usize {
        self.prs.lock().unwrap().len()
    }
}

impl PublishEnv for Env {
    fn push_autonomy(&self, slug: &str) -> Autonomy {
        assert_eq!(slug, SLUG);
        self.push
    }
    fn gate_active(&self) -> bool {
        !self.off
    }
    fn review(&self, _common: &str, _path: &str, branch: &str) -> Option<ReviewGate> {
        self.record
            .lock()
            .unwrap()
            .clone()
            .filter(|g| g.branch.as_deref() == Some(branch))
    }
    fn request_review(
        &self,
        _path: &str,
        _branch: &str,
        head: &str,
        _base: &str,
    ) -> impl Future<Output = ()> + Send {
        self.requested.lock().unwrap().push(head.to_string());
        async {}
    }
    fn pull_request(
        &self,
        _common: &str,
        dest: &Destination,
        title: &str,
        _body: &str,
    ) -> impl Future<Output = Result<u64, String>> + Send {
        assert_eq!(dest.branch, BRANCH);
        self.prs.lock().unwrap().push(title.to_string());
        async { Ok(7) }
    }
}

/// A review record of `head` in `status`.
fn record(head: &str, status: GateStatus) -> ReviewGate {
    ReviewGate {
        key: pre_pr_key("/repo/.git", BRANCH),
        number: 0,
        path: "/wt".into(),
        branch: Some(BRANCH.into()),
        status,
        head_sha: head.into(),
        reviewed_sha: (status != GateStatus::Running).then(|| head.to_string()),
        started_at: 1,
        finished_at: (status != GateStatus::Running).then_some(2),
        reviewers: Vec::new(),
    }
}

fn passed(head: &str) -> ReviewGate {
    record(head, GateStatus::Passed)
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap_or_else(|e| panic!("git {args:?} did not start: {e}"));
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Fixture {
    _dir: tempfile::TempDir,
    dir: PathBuf,
    svc: DoppelService,
    wt: PathBuf,
    bare: PathBuf,
}

impl Fixture {
    /// A repository on `main` pushed to a bare remote, a worktree on the
    /// fix's branch, and the card as a fix raum publishes: started in
    /// `SESSION`, with the destination recorded now.
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let bare = dir.join("remote.git");
        git(
            &dir,
            &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
        );
        git(&bare, &["config", "core.logAllRefUpdates", "always"]);
        let root = dir.join("repo");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["config", "user.email", "t@t"]);
        git(&root, &["config", "user.name", "t"]);
        git(&root, &["config", "commit.gpgsign", "false"]);
        std::fs::write(root.join("README.md"), "hello\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "init"]);
        git(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
        // Fixture setup: the bare remote starts with `main`.
        git(&root, &["push", "-q", "origin", "main"]);
        let wt = dir.join("wt");
        git(
            &root,
            &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", BRANCH],
        );
        let svc = DoppelService::with_root(&dir.join("state"));
        let fixture = Self {
            _dir: tmp,
            dir,
            svc,
            wt,
            bare,
        };
        fixture.start_fix();
        fixture
    }

    fn start_fix(&self) {
        let dest = self.dest();
        let wt = self.wt.to_string_lossy().into_owned();
        self.svc.mutate(SLUG, |ledger, now| {
            ledger.items.retain(|i| i.id != ITEM);
            ledger.items.push(DoppelItem {
                id: ITEM.into(),
                title: "Key the cache by tenant".into(),
                why: "Two tenants share cached rows.".into(),
                evidence: vec!["src/cache.rs:12".into()],
                status: ItemStatus::Landed,
                claimed_by: Some(SESSION.into()),
                dispatched: true,
                dispatch_auto: true,
                fix_branch: Some(BRANCH.into()),
                fix_worktree: Some(wt.clone()),
                fix_harness: Some(AgentKind::Codex),
                fix_destination: Some(dest.clone()),
                fix_session: Some(SESSION.into()),
                created_at_ms: now,
                updated_at_ms: now,
                ..DoppelItem::default()
            });
            true
        });
    }

    fn dest(&self) -> Destination {
        Destination {
            url: self.bare.to_string_lossy().into_owned(),
            branch: BRANCH.into(),
            base: "main".into(),
        }
    }

    /// Commit `body` to `path` in the fix's worktree; its sha.
    fn commit(&self, path: &str, body: &str) -> String {
        let file = self.wt.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, body).unwrap();
        git(&self.wt, &["add", "-A"]);
        git(
            &self.wt,
            &[
                "commit",
                "-q",
                "-m",
                &format!("Change {path}\n\nChecks: none."),
            ],
        );
        git(&self.wt, &["rev-parse", "HEAD"])
    }

    /// What the bare remote has on the fix's branch.
    fn remote_head(&self, bare: &Path) -> Option<String> {
        let out = std::process::Command::new("git")
            .args([
                "--git-dir",
                bare.to_str().unwrap(),
                "rev-parse",
                "--verify",
                "--quiet",
            ])
            .arg(format!("refs/heads/{BRANCH}"))
            .output()
            .unwrap();
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// Pushes the bare remote recorded on the fix's branch.
    fn pushes(&self) -> usize {
        std::fs::read_to_string(self.bare.join("logs/refs/heads").join(BRANCH))
            .map_or(0, |log| log.lines().count())
    }

    fn item(&self) -> DoppelItem {
        self.svc
            .ledger(SLUG)
            .items
            .into_iter()
            .find(|i| i.id == ITEM)
            .unwrap()
    }

    fn publish_duties(&self) -> Vec<Duty> {
        self.svc
            .store()
            .duties(SLUG, DutyFilter::All)
            .into_iter()
            .filter(|d| d.kind == DutyKind::Publish)
            .collect()
    }

    fn events(&self) -> Vec<String> {
        self.svc
            .thread(SLUG, 200)
            .into_iter()
            .filter(|m| m.role == ThreadRole::Event)
            .map(|m| m.text)
            .collect()
    }

    fn questions(&self) -> Vec<String> {
        self.svc
            .thread(SLUG, 200)
            .into_iter()
            .filter(|m| m.role == ThreadRole::Doppel && m.duty_id.is_some())
            .map(|m| m.text)
            .collect()
    }

    async fn publish(&self, env: &Env) -> PublishOutcome {
        publish_fix(&self.svc, env, SLUG, ITEM).await
    }

    fn prompt(&self, author: PromptAuthor, text: &str) {
        let session = TrackedSession {
            session_id: SESSION.into(),
            project_slug: Some(SLUG.into()),
            worktree_id: None,
            opencode_port: None,
            kind: AgentKind::Codex,
            created_at_unix_ms: 1,
            last_state: None,
            last_state_at_unix_ms: None,
            last_state_acked: false,
            last_prompt_text: None,
            last_prompt_at_unix_ms: None,
            last_prompt_author: None,
            harness_session_id: None,
        };
        let update = PromptUpdated {
            session_id: SessionId(SESSION.into()),
            harness: AgentKind::Codex,
            text: text.into(),
            submitted_at_ms: 10,
            author,
        };
        self.svc
            .note_prompt(&DoppelConfig::default(), &session, &update);
    }
}

/// The publisher reads a review as the `gh` wrapper does for `gh pr
/// create`: a pass (or the developer's skip, or a pull request from before
/// the gate) that speaks for the commit, never another commit's.
#[test]
fn a_review_vouches_for_a_commit_as_it_would_for_gh_pr_create() {
    let sha = "a".repeat(40);
    for status in [
        GateStatus::Passed,
        GateStatus::Overridden,
        GateStatus::Exempt,
    ] {
        assert!(vouches(&record(&sha, status), &sha), "{status:?}");
    }
    for status in [GateStatus::Running, GateStatus::Failed, GateStatus::Error] {
        assert!(!vouches(&record(&sha, status), &sha), "{status:?}");
    }
    assert!(!vouches(&passed(&"b".repeat(40)), &sha));
    assert!(!vouches(&passed(""), ""));
    // A shipping reviewer's own commit on top is what it vouches for.
    let on_top = ReviewGate {
        reviewed_sha: Some("c".repeat(40)),
        ..passed(&sha)
    };
    assert!(vouches(&on_top, &"c".repeat(40)));
    assert!(!vouches(&on_top, &"d".repeat(40)));
}

#[test]
fn nothing_is_pushed_while_the_review_runs() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        // No review yet: one is asked for, nothing is pushed.
        let env = Env::default();
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::Reviewing(head.clone())
        );
        assert_eq!(env.requested(), std::slice::from_ref(&head));
        // It runs: nothing more is asked, nothing pushed.
        env.set(record(&head, GateStatus::Running));
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::Reviewing(head.clone())
        );
        assert_eq!(env.requested().len(), 1);
        // A pass of another commit does not count: this one is reviewed.
        env.set(passed(&"b".repeat(40)));
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::Reviewing(head.clone())
        );
        assert_eq!(env.requested().len(), 2);
        assert_eq!(f.remote_head(&f.bare), None);
        assert_eq!(env.prs(), 0);
        assert!(f.events().is_empty(), "{:?}", f.events());
    });
}

#[test]
fn a_fix_with_no_commit_has_nothing_to_push() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let env = Env::default();
        assert_eq!(f.publish(&env).await, PublishOutcome::NothingToPush);
        assert!(env.requested().is_empty());
    });
}

/// The owner's decision D1: a committed, reviewed fix is one question, and
/// nothing reaches the remote before its Allow.
#[test]
fn a_reviewed_commit_is_one_question_before_anything_is_pushed() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let env = Env::with(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
        assert_eq!(
            f.questions(),
            [rules::push_question(
                "Key the cache by tenant",
                BRANCH,
                &head,
                1,
                None
            )]
        );
        assert_eq!(f.remote_head(&f.bare), None);
        assert_eq!(env.prs(), 0);
        assert!(f.events().is_empty(), "{:?}", f.events());
        let duty = f.publish_duties().remove(0);
        assert_eq!(duty.state, DutyState::Waiting);
        assert_eq!(duty.evidence[0].text, "src/cache.rs");
    });
}

/// Where the developer let doppel push on its own (`push = "auto"`, after
/// the trust model's offer), a commit the review gate passed is pushed and
/// its pull request opened without the question.
#[test]
fn under_push_auto_a_passed_commit_is_pushed_and_its_pull_request_opened() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let env = Env::auto(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Opened(7));
        assert_eq!(f.remote_head(&f.bare).as_deref(), Some(head.as_str()));
        assert_eq!(*env.prs.lock().unwrap(), ["Key the cache by tenant"]);
        assert_eq!(f.item().fix_pushed.as_deref(), Some(head.as_str()));
        let events = f.events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(events[0].contains("opened pull request #7"), "{events:?}");
        assert!(f.publish_duties().is_empty());
    });
}

#[test]
fn idempotent_after_success() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let env = Env::auto(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Opened(7));
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::Skipped("already pushed")
        );
        assert_eq!(f.pushes(), 1, "the bare remote's reflog shows one push");
        assert_eq!(env.prs(), 1);
        assert_eq!(f.events().len(), 1);
    });
}

/// raum quit while the review of the fix ran: the gate kills the reviewers
/// and the next start loads the record as interrupted. Published again (the
/// first beat after the start, `runtime::resume_publishing`), the commit is
/// reviewed again; nothing is handed over or pushed.
#[test]
fn a_review_cut_off_by_quitting_is_asked_for_again() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        let file = f.dir.join("review-gates.json");
        let running = vec![record(&head, GateStatus::Running)];
        std::fs::write(&file, serde_json::to_string(&running).unwrap()).unwrap();
        let loaded = crate::commands::github::review_gate::load_records(&file)
            .into_values()
            .next()
            .unwrap();
        assert!(loaded.interrupted(), "{loaded:?}");
        let env = Env::with(loaded);
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::Reviewing(head.clone())
        );
        assert_eq!(env.requested(), std::slice::from_ref(&head));
        assert!(f.events().is_empty(), "{:?}", f.events());
        assert!(!f.item().fix_handed_over);
        assert_eq!(f.remote_head(&f.bare), None);
    });
}

/// raum quit after its push reached the remote but before it opened the
/// pull request or noted the push. Published again, nothing is pushed a
/// second time and the pull request is opened.
#[test]
fn a_push_the_quit_cut_off_is_finished_without_pushing_twice() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let spec = format!("{head}:refs/heads/{BRANCH}");
        git(
            &f.dir.join("repo"),
            &["push", "-q", f.bare.to_str().unwrap(), &spec],
        );
        assert_eq!(f.pushes(), 1);
        assert_eq!(f.item().fix_pushed, None);
        let env = Env::auto(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Opened(7));
        assert_eq!(f.pushes(), 1, "the bare remote's reflog shows one push");
        assert_eq!(env.prs(), 1);
        assert_eq!(f.item().fix_pushed.as_deref(), Some(head.as_str()));
    });
}

/// A shipping reviewer's own commit on top counts as reviewed, as for `gh
/// pr create`: it is the commit asked about, with no second review.
#[test]
fn a_reviewer_commit_on_top_counts_as_reviewed() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let handed = f.commit("src/cache.rs", "fn key() {}\n");
        let on_top = f.commit("src/cache.rs", "fn key() { 1 }\n");
        let gate = ReviewGate {
            reviewed_sha: Some(on_top.clone()),
            ..passed(&handed)
        };
        let env = Env::with(gate.clone());
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(on_top.clone()));
        assert!(env.requested().is_empty());
        // Where doppel may push on its own, that commit is pushed.
        let env = Env::auto(gate);
        let f2 = Fixture::new();
        let handed = f2.commit("src/cache.rs", "fn key() {}\n");
        let on_top = f2.commit("src/cache.rs", "fn key() { 1 }\n");
        env.set(ReviewGate {
            reviewed_sha: Some(on_top.clone()),
            ..passed(&handed)
        });
        assert_eq!(f2.publish(&env).await, PublishOutcome::Opened(7));
        assert_eq!(f2.remote_head(&f2.bare), Some(on_top));
        assert!(env.requested().is_empty());
    });
}

/// One question per fix: once its pull request is open, a later commit on
/// the branch is the pull request's, and raum asks nothing more.
#[test]
fn after_its_pull_request_opened_a_later_commit_is_not_asked_about() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let env = Env::auto(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Opened(7));
        let later = f.commit("src/cache.rs", "fn key(tenant: u64) {}\n");
        env.set(passed(&later));
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::Skipped("its pull request is open")
        );
        assert_eq!(f.pushes(), 1);
        assert!(f.publish_duties().is_empty());
    });
}

#[test]
fn gate_failed_pushes_nothing() {
    let _path = path_lock();
    block_on(async {
        for status in [GateStatus::Failed, GateStatus::Error] {
            let f = Fixture::new();
            let head = f.commit("src/cache.rs", "fn key() {}\n");
            let mut gate = record(&head, status);
            gate.reviewers = vec![ReviewerRun {
                id: "codex-review".into(),
                label: "Codex review".into(),
                harness: Some(AgentKind::Codex),
                status: if status == GateStatus::Failed {
                    ReviewerStatus::Failed
                } else {
                    ReviewerStatus::Error
                },
                started_at: Some(1),
                finished_at: Some(2),
                detail: None,
                log_path: "/logs/codex-review.log".into(),
            }];
            let env = Env::with(gate);
            let PublishOutcome::HandedOver(reason) = f.publish(&env).await else {
                panic!("a review that did not pass hands over");
            };
            assert!(reason.contains("/logs/codex-review.log"), "{reason}");
            assert_eq!(f.remote_head(&f.bare), None);
            assert_eq!(env.prs(), 0);
            assert!(env.requested().is_empty());
            let events = f.events();
            assert_eq!(events.len(), 1);
            assert!(events[0].starts_with(&format!("The fix is committed on `{BRANCH}` in ")));
            // Handed over: raum publishes nothing more of it.
            assert_eq!(
                f.publish(&env).await,
                PublishOutcome::Skipped("left to the developer")
            );
            assert_eq!(f.events().len(), 1);
        }
    });
}

/// With no review gate there is no review to wait for: doppel asks, even
/// where it may push on its own, and Allow pushes.
#[test]
fn with_the_gate_off_it_always_asks() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        let env = Env {
            off: true,
            ..Env::auto(record(&head, GateStatus::Failed))
        };
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
        assert!(env.requested().is_empty());
        assert_eq!(f.remote_head(&f.bare), None);
        let duty = f.publish_duties().remove(0);
        let said = answer(&f.svc, &env, SLUG, &duty.id, true).await.unwrap();
        assert_eq!(said, hold::pushed(&head, 7));
        assert_eq!(f.remote_head(&f.bare), Some(head));
    });
}

/// `[doppel] push = "off"`: raum pushes none of doppel's fixes there, and
/// says so once.
#[test]
fn push_off_hands_over() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        f.commit("src/cache.rs", "fn key() {}\n");
        let env = Env {
            push: Autonomy::Off,
            ..Env::default()
        };
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::HandedOver(rules::PUSH_OFF.into())
        );
        assert!(env.requested().is_empty());
        assert!(f.publish_duties().is_empty());
        assert!(f.events()[0].ends_with(rules::PUSH_OFF));
    });
}

/// raum never pushes to the branch the pull request would target.
#[test]
fn never_to_the_default_branch() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        f.svc.mutate(SLUG, |ledger, _| {
            let dest = ledger.item_mut(ITEM).unwrap().fix_destination.as_mut();
            dest.unwrap().branch = "main".into();
            true
        });
        let env = Env::auto(passed(&head));
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::HandedOver(rules::DEFAULT_BRANCH.into())
        );
        let common = git_common_dir(&f.wt.to_string_lossy()).unwrap();
        let main = Destination {
            branch: "main".into(),
            ..f.dest()
        };
        assert_eq!(
            push(&common, &main, &head),
            Err(rules::DEFAULT_BRANCH.to_string())
        );
        assert_eq!(f.pushes(), 0);
    });
}

#[test]
fn push_goes_to_the_recorded_url_not_the_remote_name() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        let decoy = f.dir.join("decoy.git");
        git(&f.dir, &["init", "-q", "--bare", decoy.to_str().unwrap()]);
        // `origin` now names somewhere else.
        git(
            &f.wt,
            &["remote", "set-url", "origin", decoy.to_str().unwrap()],
        );
        let env = Env::auto(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Opened(7));
        assert_eq!(f.remote_head(&f.bare), Some(head));
        assert_eq!(f.remote_head(&decoy), None);
    });
}

#[test]
fn no_force_push() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        // Someone else's commit is on the remote branch.
        let other = f.dir.join("other");
        git(
            &f.dir,
            &[
                "clone",
                "-q",
                f.bare.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        git(&other, &["checkout", "-q", "-b", BRANCH]);
        std::fs::write(other.join("theirs.txt"), "theirs\n").unwrap();
        git(&other, &["add", "."]);
        git(
            &other,
            &[
                "-c",
                "user.email=o@o",
                "-c",
                "user.name=o",
                "commit",
                "-q",
                "-m",
                "theirs",
            ],
        );
        // Fixture setup: their commit reaches the bare remote.
        git(&other, &["push", "-q", "origin", BRANCH]);
        let theirs = f.remote_head(&f.bare).unwrap();
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        let env = Env::auto(passed(&head));
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::HandedOver(rules::ON_THE_REMOTE.into())
        );
        assert_eq!(f.remote_head(&f.bare), Some(theirs));
        assert_eq!(env.prs(), 0);
        // And the push itself is never forced.
        let source = include_str!("publish.rs");
        assert!(!source.contains(&["--", "force"].concat()));
        assert!(source.contains("let spec = format!(\"{sha}:{refname}\");"));
    });
}

#[test]
fn the_push_runs_no_hook_the_fix_wrote() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        // The project keeps its hooks in the repository, as husky does.
        git(&f.wt, &["config", "core.hooksPath", ".githooks"]);
        let marker = f.dir.join("hook-ran");
        let head = f.commit(
            ".githooks/pre-push",
            &format!("#!/bin/sh\ntouch {}\n", marker.display()),
        );
        std::fs::set_permissions(
            f.wt.join(".githooks/pre-push"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let env = Env::with(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
        let duty = f.publish_duties().remove(0);
        // Allow pushes without running it.
        let said = answer(&f.svc, &env, SLUG, &duty.id, true).await.unwrap();
        assert_eq!(said, hold::pushed(&head, 7));
        assert_eq!(f.remote_head(&f.bare), Some(head));
        assert!(!marker.exists(), "the pre-push hook ran");
    });
}

#[test]
fn a_question_is_one_publish_duty_and_a_replay_is_existing() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit(".github/workflows/ci.yml", "on: push\n");
        let env = Env::with(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
        let duties = f.publish_duties();
        assert_eq!(duties.len(), 1);
        assert_eq!(duties[0].subject, hold::subject(ITEM, &head));
        assert_eq!(duties[0].state, DutyState::Waiting);
        assert_eq!(duties[0].item_id.as_deref(), Some(ITEM));
        assert_eq!(f.questions().len(), 1, "{:?}", f.questions());
        assert_eq!(f.remote_head(&f.bare), None);
        assert_eq!(env.prs(), 0);
    });
}

/// A fix whose brief came from outside text always asks, whatever the
/// developer let doppel do on its own.
#[test]
fn outside_text_always_asks_even_under_push_auto() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        f.svc.mutate(SLUG, |ledger, _| {
            ledger.item_mut(ITEM).unwrap().outside_input = true;
            true
        });
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        let env = Env::auto(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head));
        assert_eq!(f.remote_head(&f.bare), None);
        assert_eq!(env.prs(), 0);
    });
}

/// A fix that changes how the project is built, published or instructed
/// asks even where doppel may push on its own, and the question says why.
#[test]
fn under_push_auto_a_change_to_ci_publishing_or_instructions_still_asks_and_says_why() {
    let _path = path_lock();
    block_on(async {
        for (path, why) in [
            (".github/workflows/ci.yml", "it changes CI"),
            ("Dockerfile", "it changes how releases are published"),
            ("docs/AGENTS.md", "it changes what agents read"),
            (".husky/pre-commit", "it changes git hooks"),
            ("DOPPEL.md", "it changes doppel's own instructions"),
        ] {
            let f = Fixture::new();
            let head = f.commit(path, "changed\n");
            let env = Env::auto(passed(&head));
            assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
            assert_eq!(
                f.questions(),
                [rules::push_question(
                    "Key the cache by tenant",
                    BRANCH,
                    &head,
                    1,
                    Some(why)
                )],
                "{path}"
            );
            assert_eq!(f.remote_head(&f.bare), None, "{path}");
            assert_eq!(env.prs(), 0);
            // Allow pushes it, as for any question.
            let duty = f.publish_duties().remove(0);
            let said = answer(&f.svc, &env, SLUG, &duty.id, true).await.unwrap();
            assert_eq!(said, hold::pushed(&head, 7));
            assert_eq!(f.remote_head(&f.bare), Some(head));
        }
    });
}

/// A fix's branch exists nowhere else until raum pushes it. Found on the
/// remote at another commit, someone else pushed it: raum does not push
/// over it, even a commit that would only add to it, and says so once.
#[test]
fn a_branch_already_on_the_remote_is_not_pushed_over() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let first = f.commit("src/cache.rs", "fn key() {}\n");
        // Fixture setup: something pushed the fix's first commit.
        let spec = format!("{first}:refs/heads/{BRANCH}");
        git(
            &f.dir.join("repo"),
            &["push", "-q", f.bare.to_str().unwrap(), &spec],
        );
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let env = Env::with(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
        let duty = f.publish_duties().remove(0);
        let said = answer(&f.svc, &env, SLUG, &duty.id, true).await.unwrap();
        assert_eq!(said, rules::ON_THE_REMOTE);
        assert_eq!(f.remote_head(&f.bare), Some(first.clone()));
        assert_eq!(f.pushes(), 1, "only the fixture's push");
        assert_eq!(env.prs(), 0);
        let told: Vec<String> = f
            .events()
            .into_iter()
            .filter(|e| e.contains(rules::ON_THE_REMOTE))
            .collect();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].starts_with(&format!("The fix is committed on `{BRANCH}` in ")));
        // Left to the developer: nothing more is pushed or said.
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::Skipped("left to the developer")
        );
        assert_eq!(f.remote_head(&f.bare), Some(first));
    });
}

/// While a fix waits for its question (or for raum to push it under
/// `auto`), the review gate gives it read-only reviewers only; once it is
/// pushed, or left to the developer, its branch is reviewed like any other.
#[test]
fn a_fix_awaiting_its_push_is_reviewed_read_only() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let common = git_common_dir(&f.wt.to_string_lossy()).unwrap();
        let projects = vec![(SLUG.to_string(), f.dir.join("repo"))];
        let awaits = |f: &Fixture, branch: &str| awaits_push_in(&f.svc, &common, branch, &projects);
        assert!(awaits(&f, BRANCH));
        assert!(!awaits(&f, "feature/mine"), "another branch");
        assert!(
            !awaits_push_in(&f.svc, &common, BRANCH, &[]),
            "a project doppel does not know"
        );
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let env = Env::with(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
        assert!(awaits(&f, BRANCH), "the question waits");
        let duty = f.publish_duties().remove(0);
        answer(&f.svc, &env, SLUG, &duty.id, true).await.unwrap();
        assert!(!awaits(&f, BRANCH), "pushed: its pull request's now");

        // Left to the developer, or taken over: theirs.
        let f = Fixture::new();
        let common = git_common_dir(&f.wt.to_string_lossy()).unwrap();
        let projects = vec![(SLUG.to_string(), f.dir.join("repo"))];
        f.commit("src/cache.rs", "fn key() {}\n");
        let off = Env {
            push: Autonomy::Off,
            ..Env::default()
        };
        assert!(matches!(
            f.publish(&off).await,
            PublishOutcome::HandedOver(_)
        ));
        assert!(!awaits_push_in(&f.svc, &common, BRANCH, &projects));
        f.svc.mutate(SLUG, |ledger, _| {
            let item = ledger.item_mut(ITEM).unwrap();
            item.fix_handed_over = false;
            item.fix_taken_over = true;
            true
        });
        assert!(!awaits_push_in(&f.svc, &common, BRANCH, &projects));
        // A fix raum does not publish (no destination) is the developer's.
        f.svc.mutate(SLUG, |ledger, _| {
            let item = ledger.item_mut(ITEM).unwrap();
            item.fix_taken_over = false;
            item.fix_destination = None;
            true
        });
        assert!(!awaits_push_in(&f.svc, &common, BRANCH, &projects));
    });
}

/// Plan 70 A7: an investigation that read web pages makes its card's fix
/// brief outside text. doppel starts no fix for it on its own, a session
/// working on it is outside, and a commit for it waits for a click even
/// where doppel may push on its own.
#[test]
fn a_web_informed_report_blocks_an_automatic_fix_and_holds_the_push() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        f.svc.mutate(SLUG, |ledger, now| {
            let origin = crate::commands::doppel::service::research_origin(true, false);
            assert!(ledger.set_research(ITEM, "A forum post says: key by tenant.", origin, now));
            true
        });
        let ledger = f.svc.ledger(SLUG);
        assert!(ledger.items[0].research_is_outside());
        // The fix doppel would start on its own is refused for that reason.
        let auto = DoppelConfig {
            enabled: true,
            fix: Autonomy::Auto,
            ..DoppelConfig::default()
        };
        let mut open = ledger.clone();
        open.items[0].status = ItemStatus::Open;
        let later = 30 * 24 * 3_600_000;
        assert_eq!(
            auto_fix_refusal(&auto, &open, ITEM, true, false, later),
            Some("its investigation could read web pages")
        );
        // Without the web the same report changes nothing.
        open.items[0].research_origin =
            crate::commands::doppel::service::research_origin(false, false);
        assert_eq!(
            auto_fix_refusal(&auto, &open, ITEM, true, false, later),
            None
        );
        // Its worker session's text is outside text for the look.
        assert!(raum_core::doppel::authority::session_is_outside(
            SESSION, &ledger
        ));
        // And its commit waits for the developer.
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        let env = Env::auto(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head));
        assert_eq!(f.questions().len(), 1);
        assert_eq!(f.remote_head(&f.bare), None);
    });
}

#[test]
fn a_newer_commit_replaces_the_older_question() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let first = f.commit(".github/workflows/ci.yml", "on: push\n");
        let env = Env::with(passed(&first));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(first.clone()));
        let second = f.commit(".github/workflows/ci.yml", "on: [push, pull_request]\n");
        env.set(passed(&second));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(second.clone()));
        let duties = f.publish_duties();
        let older = duties
            .iter()
            .find(|d| d.subject == hold::subject(ITEM, &first))
            .unwrap();
        assert_eq!(older.state, DutyState::Dropped);
        assert_eq!(older.result.as_deref(), Some(hold::REPLACED));
        let newer = duties
            .iter()
            .find(|d| d.subject == hold::subject(ITEM, &second))
            .unwrap();
        assert_eq!(newer.state, DutyState::Waiting);
        // Answering the old question pushes nothing.
        assert!(answer(&f.svc, &env, SLUG, &older.id, true).await.is_err());
        assert_eq!(f.remote_head(&f.bare), None);
    });
}

#[test]
fn allow_pushes_that_commit_only_and_counts_toward_trust() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("AGENTS.md", "Be careful.\n");
        let env = Env::with(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
        let duty = f.publish_duties().remove(0);
        let said = answer(&f.svc, &env, SLUG, &duty.id, true).await.unwrap();
        assert_eq!(said, hold::pushed(&head, 7));
        assert_eq!(f.remote_head(&f.bare), Some(head.clone()));
        assert_eq!(f.pushes(), 1);
        assert_eq!(env.prs(), 1);
        let duty = f.publish_duties().remove(0);
        assert_eq!(duty.state, DutyState::Done);
        assert_eq!(
            duty.result.as_deref(),
            Some(hold::pushed(&head, 7).as_str())
        );
        // Answered once: a second answer changes nothing.
        assert!(answer(&f.svc, &env, SLUG, &duty.id, true).await.is_err());
        assert_eq!(f.pushes(), 1);
        // The click is kept for learning.
        let clicks =
            f.svc
                .store()
                .episodes_since(SLUG, 0, &[raum_core::doppel::EpisodeKind::Click], 10);
        assert_eq!(clicks.len(), 1);
        assert_eq!(clicks[0].verdict.as_deref(), Some("publish_allowed"));
        // And counted toward the offer to push on its own (`trust`).
        let ledger = f.svc.ledger(SLUG);
        assert_eq!((ledger.pushes_allowed, ledger.pushes_declined), (1, 0));
    });
}

#[test]
fn pushes_exactly_the_passed_sha_even_if_the_worktree_moved() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let held = f.commit("CLAUDE.md", "Use tabs.\n");
        let env = Env::with(passed(&held));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(held.clone()));
        let duty = f.publish_duties().remove(0);
        // The worktree moves on after the question was asked.
        let later = f.commit("src/later.rs", "fn later() {}\n");
        assert_ne!(later, held);
        answer(&f.svc, &env, SLUG, &duty.id, true).await.unwrap();
        assert_eq!(f.remote_head(&f.bare), Some(held));
    });
}

#[test]
fn the_answer_reads_the_sha_and_destination_from_the_duty_not_the_caller() {
    let _path = path_lock();
    block_on(async {
        // The command takes the project, the duty and the answer: nothing a
        // caller could point elsewhere.
        let source = include_str!("publish.rs");
        let start = source.find("pub async fn doppel_publish_answer").unwrap();
        let signature = &source[start..start + source[start..].find(") ->").unwrap()];
        let params: Vec<&str> = signature
            .split(['(', ','])
            .skip(1)
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| p.split(':').next().unwrap().trim())
            .collect();
        assert_eq!(params, ["app", "project_slug", "duty_id", "allow"]);
        // And what it pushes is the duty's: the anchor's commit to the detail's
        // destination, here the commit held, not the worktree's head.
        let f = Fixture::new();
        let held = f.commit(".mcp.json", "{}\n");
        let env = Env::with(passed(&held));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(held.clone()));
        let duty = f.publish_duties().remove(0);
        assert_eq!(hold::sha(&duty), Some(held.as_str()));
        assert_eq!(hold::destination(&duty), Some(f.dest()));
        f.commit("src/x.rs", "x\n");
        answer(&f.svc, &env, SLUG, &duty.id, true).await.unwrap();
        assert_eq!(f.remote_head(&f.bare), Some(held));
    });
}

#[test]
fn allow_is_bound_to_the_destination() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit(".raum.toml", "[doppel]\n");
        let env = Env::with(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
        let duty = f.publish_duties().remove(0);
        // The card's destination changed after the question was asked.
        let elsewhere = f.dir.join("elsewhere.git");
        git(
            &f.dir,
            &["init", "-q", "--bare", elsewhere.to_str().unwrap()],
        );
        f.svc.mutate(SLUG, |ledger, _| {
            ledger.item_mut(ITEM).unwrap().fix_destination = Some(Destination {
                url: elsewhere.to_string_lossy().into_owned(),
                branch: BRANCH.into(),
                base: "main".into(),
            });
            true
        });
        let said = answer(&f.svc, &env, SLUG, &duty.id, true).await.unwrap();
        assert!(
            said.starts_with("Not pushed: where the fix goes changed"),
            "{said}"
        );
        assert_eq!(f.remote_head(&f.bare), None);
        assert_eq!(f.remote_head(&elsewhere), None);
        assert_eq!(f.publish_duties()[0].state, DutyState::Dropped);
        // A review that no longer stands pushes nothing either.
        let f = Fixture::new();
        let head = f.commit(".raum.toml", "[doppel]\n");
        let env = Env::with(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
        let duty = f.publish_duties().remove(0);
        env.set(record(&head, GateStatus::Running));
        let said = answer(&f.svc, &env, SLUG, &duty.id, true).await.unwrap();
        assert!(said.contains("the review gate has not passed"), "{said}");
        assert_eq!(f.remote_head(&f.bare), None);
    });
}

#[test]
fn not_this_one_leaves_the_branch_local_says_where_and_blocks_an_automatic_retry() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit(".github/dependabot.yml", "version: 2\n");
        let env = Env::with(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Asked(head.clone()));
        let duty = f.publish_duties().remove(0);
        let said = answer(&f.svc, &env, SLUG, &duty.id, false).await.unwrap();
        let declined = hold::declined(&head, BRANCH, &f.wt.to_string_lossy());
        assert_eq!(said, declined);
        assert!(said.contains(&format!("`{BRANCH}` in {}", f.wt.display())));
        assert_eq!(f.events(), std::slice::from_ref(&declined));
        let duty = f.publish_duties().remove(0);
        assert_eq!(duty.state, DutyState::Dropped);
        assert_eq!(duty.result.as_deref(), Some(declined.as_str()));
        let item = f.item();
        assert_eq!(item.status, ItemStatus::Open);
        assert_eq!(item.note.as_deref(), Some(declined.as_str()));
        assert!(item.fix_declined);
        // One "Not this one" means doppel keeps asking (`trust`).
        assert_eq!(f.svc.ledger(SLUG).pushes_declined, 1);
        assert_eq!(f.remote_head(&f.bare), None);
        assert_eq!(env.prs(), 0);
        // No automatic attempt starts on it again.
        let cfg = DoppelConfig {
            enabled: true,
            fix: Autonomy::Auto,
            ..DoppelConfig::default()
        };
        let ledger = f.svc.ledger(SLUG);
        assert_eq!(
            auto_fix_refusal(&cfg, &ledger, ITEM, true, false, now_ms()),
            Some("you said no to pushing its last fix")
        );
        let clicks =
            f.svc
                .store()
                .episodes_since(SLUG, 0, &[raum_core::doppel::EpisodeKind::Click], 10);
        assert_eq!(clicks[0].verdict.as_deref(), Some("publish_declined"));
    });
}

#[test]
fn a_typed_prompt_in_the_worker_session_hands_over() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        f.prompt(PromptAuthor::Typed, "also rename the module");
        assert!(f.item().fix_taken_over);
        let env = Env::with(passed(&head));
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::HandedOver(rules::TAKEN_OVER.into())
        );
        assert_eq!(f.remote_head(&f.bare), None);
        // Another session's message counts the same.
        let f = Fixture::new();
        f.prompt(PromptAuthor::Agent, "here is what I found");
        assert!(f.item().fix_taken_over);
    });
}

#[test]
fn doppels_launch_brief_and_raum_text_do_not_hand_over() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        f.prompt(
            PromptAuthor::Doppel,
            &format!("{} Key the cache by tenant", claim_marker(ITEM)),
        );
        f.prompt(PromptAuthor::Raum, "The command finished:\n0 failed");
        assert!(!f.item().fix_taken_over);
        let env = Env::auto(passed(&head));
        assert_eq!(f.publish(&env).await, PublishOutcome::Opened(7));
    });
}

#[test]
fn a_typed_prompt_quoting_the_claim_marker_still_hands_over() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        f.prompt(
            PromptAuthor::Typed,
            &format!("{} keep going", claim_marker(ITEM)),
        );
        assert!(f.item().fix_taken_over);
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        let env = Env::with(passed(&head));
        assert_eq!(
            f.publish(&env).await,
            PublishOutcome::HandedOver(rules::TAKEN_OVER.into())
        );
    });
}

#[test]
fn an_unknown_author_in_the_worker_session_hands_over() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        f.prompt(PromptAuthor::Unknown, "continue");
        assert!(f.item().fix_taken_over);
        // A prompt in another session leaves the fix alone.
        let g = Fixture::new();
        let session = TrackedSession {
            session_id: "raum-claude-9".into(),
            project_slug: Some(SLUG.into()),
            worktree_id: None,
            opencode_port: None,
            kind: AgentKind::ClaudeCode,
            created_at_unix_ms: 1,
            last_state: None,
            last_state_at_unix_ms: None,
            last_state_acked: false,
            last_prompt_text: None,
            last_prompt_at_unix_ms: None,
            last_prompt_author: None,
            harness_session_id: None,
        };
        let update = PromptUpdated {
            session_id: SessionId("raum-claude-9".into()),
            harness: AgentKind::ClaudeCode,
            text: "unrelated".into(),
            submitted_at_ms: 10,
            author: PromptAuthor::Typed,
        };
        g.svc
            .note_prompt(&DoppelConfig::default(), &session, &update);
        assert!(!g.item().fix_taken_over);
    });
}

#[test]
fn the_publisher_is_called_when_a_review_of_a_doppel_branch_ends() {
    let gate = include_str!("../github/review_gate.rs");
    let call = ["publish::", "after_review("].concat();
    // At every run's end; the publisher leaves other branches alone.
    assert_eq!(gate.matches(call.as_str()).count(), 1);
    let service = include_str!("service.rs");
    assert!(service.contains(&["publish::", "after_turn("].concat()));
}

#[test]
fn the_pull_request_number_is_read_from_gh() {
    assert_eq!(pr_number("https://github.com/o/r/pull/42\n"), Some(42));
    assert_eq!(
        pr_number("Creating pull request\nhttps://github.com/o/r/pull/7"),
        Some(7)
    );
    assert_eq!(pr_number("nothing"), None);
}
