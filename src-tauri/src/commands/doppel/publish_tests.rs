//! raum's publisher against a real repository, a linked worktree for the
//! fix and a local bare repository as its remote. Nothing leaves the
//! machine: the only remotes are the bare fixtures.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use raum_core::agent::{AgentKind, SessionId};
use raum_core::agent_state::PromptUpdated;
use raum_core::config::{Autonomy, DoppelConfig, Level, Lifecycle, ProjectConfig, TrackedSession};
use raum_core::doppel::duty::publish as hold;
use raum_core::doppel::ledger::claim_marker;
use raum_core::doppel::publish::{self as rules, Destination};
use raum_core::doppel::store::delegation::{
    Attempt, AttemptAction, AttemptKey, DecisionMode, Launch, Observation, ReceiptEffect,
    Repository, Reservation, ReserveRequest, Settlement, SourceKind,
};
use raum_core::doppel::{DoppelItem, Duty, DutyFilter, FixPr, ItemStatus, ThreadRole};
use raum_core::provenance::PromptAuthor;

use super::*;
use crate::commands::doppel::config_for_project;
use crate::commands::doppel::delegation::{SessionSeen, card_subject, own_source};
use crate::commands::doppel::dispatch::auto_fix_refusal;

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

/// `gh`, as a test sets it: every pull request opened is #7.
#[derive(Default)]
struct Env {
    prs: Mutex<Vec<String>>,
}

impl Env {
    fn prs(&self) -> usize {
        self.prs.lock().unwrap().len()
    }
}

impl PublishEnv for Env {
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

    async fn publish(&self) -> PublishOutcome {
        publish_fix(&self.svc, SLUG, ITEM).await
    }

    /// What raum recorded of its last push of the fix.
    fn receipt(&self) -> PushReceipt {
        self.item().fix_push_receipt.expect("a push receipt")
    }

    /// Publish as the app does where the developer let doppel handle the
    /// card's stage (`handled` is what [`unasked_now`] says, at every read).
    async fn publish_handled(&self, env: &impl PublishEnv, handled: bool) -> PublishOutcome {
        publish(
            &self.svc,
            env,
            SLUG,
            &PublishKind::Fix(ITEM.into()),
            &move || handled,
        )
        .await
    }

    /// The developer's Allow on the one live push question.
    async fn allow(&self, env: &Env) -> String {
        let duty = self
            .publish_duties()
            .into_iter()
            .find(|d| d.state.is_live())
            .expect("a push question");
        answer(&self.svc, env, SLUG, &duty.id, true).await.unwrap()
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

#[test]
fn a_fix_with_no_commit_has_nothing_to_push() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        assert_eq!(f.publish().await, PublishOutcome::NothingToPush);
        assert!(f.publish_duties().is_empty());
    });
}

/// The owner's rule: a committed fix is one question, and nothing reaches
/// the remote before the developer's Allow on it.
#[test]
fn a_committed_fix_is_one_question_before_anything_is_pushed() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        // Asked again (a later turn's end, a start), it is the same question.
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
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
        assert!(f.events().is_empty(), "{:?}", f.events());
        let duty = f.publish_duties().remove(0);
        assert_eq!(duty.state, DutyState::Waiting);
        assert_eq!(duty.evidence[0].text, "src/cache.rs");
    });
}

#[test]
fn idempotent_after_success() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        assert_eq!(f.allow(&env).await, hold::pushed(&head, 7));
        assert_eq!(f.item().fix_pushed.as_deref(), Some(head.as_str()));
        let events = f.events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(events[0].contains("opened pull request #7"), "{events:?}");
        assert_eq!(f.publish().await, PublishOutcome::Skipped("already pushed"));
        assert_eq!(f.pushes(), 1, "the bare remote's reflog shows one push");
        assert_eq!(env.prs(), 1);
        assert_eq!(f.events().len(), 1);
    });
}

/// raum quit after the Allow's push reached the remote but before it opened
/// the pull request or settled the question. The question still waits;
/// allowed again, nothing is pushed a second time and the pull request is
/// opened.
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
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        assert_eq!(f.allow(&env).await, hold::pushed(&head, 7));
        assert_eq!(f.pushes(), 1, "the bare remote's reflog shows one push");
        assert_eq!(env.prs(), 1);
        assert_eq!(f.item().fix_pushed.as_deref(), Some(head.as_str()));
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
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        assert_eq!(f.allow(&env).await, hold::pushed(&head, 7));
        f.commit("src/cache.rs", "fn key(tenant: u64) {}\n");
        assert_eq!(
            f.publish().await,
            PublishOutcome::Skipped("its pull request is open")
        );
        assert_eq!(f.pushes(), 1);
        assert_eq!(f.questions().len(), 1, "{:?}", f.questions());
        assert!(f.publish_duties().iter().all(|d| !d.state.is_live()));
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
        assert_eq!(
            f.publish().await,
            PublishOutcome::HandedOver(rules::DEFAULT_BRANCH.into())
        );
        assert!(f.publish_duties().is_empty(), "nothing is asked");
        let common = git_common_dir(&f.wt.to_string_lossy()).unwrap();
        let main = Destination {
            branch: "main".into(),
            ..f.dest()
        };
        assert_eq!(
            push(&common, &main, &head, || true),
            Err(rules::DEFAULT_BRANCH.to_string())
        );
        assert_eq!(f.pushes(), 0);
    });
}

/// Nothing leaves raum that is not on record first: a push whose record
/// could not be kept is not made.
#[test]
fn a_push_that_cannot_be_recorded_is_not_made() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        let common = git_common_dir(&f.wt.to_string_lossy()).unwrap();
        assert_eq!(
            push(&common, &f.dest(), &head, || false),
            Ok(Pushed::Unrecorded)
        );
        assert_eq!(f.remote_head(&f.bare), None);
        assert_eq!(f.pushes(), 0);
        // Recorded, it is pushed now; asked again, it is found there.
        assert_eq!(push(&common, &f.dest(), &head, || true), Ok(Pushed::Now));
        let mut asked = false;
        let found = push(&common, &f.dest(), &head, || {
            asked = true;
            true
        });
        assert_eq!(found, Ok(Pushed::Found));
        assert!(!asked, "nothing more to record: nothing is pushed");
        assert_eq!(f.pushes(), 1);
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
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        assert_eq!(f.allow(&env).await, hold::pushed(&head, 7));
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
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head));
        assert_eq!(f.allow(&env).await, rules::ON_THE_REMOTE);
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
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        // Allow pushes without running it.
        assert_eq!(f.allow(&env).await, hold::pushed(&head, 7));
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
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        let duties = f.publish_duties();
        assert_eq!(duties.len(), 1);
        assert_eq!(duties[0].subject, hold::subject(ITEM, &head));
        assert_eq!(duties[0].state, DutyState::Waiting);
        assert_eq!(duties[0].item_id.as_deref(), Some(ITEM));
        assert_eq!(f.questions().len(), 1, "{:?}", f.questions());
        assert_eq!(f.remote_head(&f.bare), None);
    });
}

/// A fix whose brief came from outside text asks, as every fix does.
#[test]
fn a_fix_from_outside_text_asks() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        f.svc.mutate(SLUG, |ledger, _| {
            ledger.item_mut(ITEM).unwrap().outside_input = true;
            true
        });
        let head = f.commit("src/cache.rs", "fn key() {}\n");
        assert_eq!(f.publish().await, PublishOutcome::Asked(head));
        assert_eq!(f.questions().len(), 1);
        assert_eq!(f.remote_head(&f.bare), None);
    });
}

/// A fix that changes how the project is built, published or instructed
/// says so in its question.
#[test]
fn a_change_to_ci_publishing_or_instructions_says_so_in_its_question() {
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
            let env = Env::default();
            assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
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
            assert_eq!(f.allow(&env).await, hold::pushed(&head, 7));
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
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        assert_eq!(f.allow(&env).await, rules::ON_THE_REMOTE);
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
            f.publish().await,
            PublishOutcome::Skipped("left to the developer")
        );
        assert_eq!(f.remote_head(&f.bare), Some(first));
    });
}

/// Plan 70 A7: an investigation that read web pages makes its card's fix
/// brief outside text. doppel starts no fix for it on its own, a session
/// working on it is outside, and a commit for it waits for a click, as every
/// fix's does.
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
        assert_eq!(f.publish().await, PublishOutcome::Asked(head));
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
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(first.clone()));
        let second = f.commit(".github/workflows/ci.yml", "on: [push, pull_request]\n");
        assert_eq!(f.publish().await, PublishOutcome::Asked(second.clone()));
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
fn allow_pushes_that_commit_only() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("AGENTS.md", "Be careful.\n");
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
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
    });
}

#[test]
fn pushes_exactly_the_asked_sha_even_if_the_worktree_moved() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let held = f.commit("CLAUDE.md", "Use tabs.\n");
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(held.clone()));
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
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(held.clone()));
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
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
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
        assert_eq!(env.prs(), 0);
    });
}

#[test]
fn not_this_one_leaves_the_branch_local_says_where_and_blocks_an_automatic_retry() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit(".github/dependabot.yml", "version: 2\n");
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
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
        f.commit("src/cache.rs", "fn key() {}\n");
        f.prompt(PromptAuthor::Typed, "also rename the module");
        assert!(f.item().fix_taken_over);
        assert_eq!(
            f.publish().await,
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
        assert_eq!(f.publish().await, PublishOutcome::Asked(head));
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
        f.commit("src/cache.rs", "fn key() {}\n");
        assert_eq!(
            f.publish().await,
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
fn the_publisher_is_called_at_a_fix_sessions_turn_end() {
    let service = include_str!("service.rs");
    assert!(service.contains(&["publish::", "after_turn("].concat()));
}

/// The owner's rule (changed 2026-12-16): raum pushes a fix after the
/// developer's Allow on that fix's question, or without one where their
/// setup said to handle its stage. The one place that pushes is called from
/// those two, and nowhere else.
#[test]
fn only_an_allow_or_a_handled_stage_pushes() {
    let source = include_str!("publish.rs");
    let span = |start: &str| {
        let at = source.find(start).unwrap();
        at..at + source[at..].find("\n}\n").unwrap()
    };
    let answer = span("pub(crate) async fn answer(");
    let publish = span("pub(crate) async fn publish(");
    let calls: Vec<usize> = source
        .match_indices("push_and_open(")
        .map(|(at, _)| at)
        .filter(|at| !source[..*at].ends_with("async fn "))
        .collect();
    // Two calls: in the publisher, only where the stage is handled and
    // nothing about the fix asks first; in the answer, after Allow was
    // checked.
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(source.matches("async fn push_and_open(").count(), 1);
    assert!(publish.contains(&calls[0]));
    assert!(
        source[publish.start..calls[0]]
            .contains("if handled() && rules::asks_first(&changed).is_none() {")
    );
    assert!(answer.contains(&calls[1]));
    assert!(source[answer.start..calls[1]].contains("if !allow {"));
    // `handled` comes from the developer's setup and the shared decision on
    // the push, read when it is asked, nowhere else.
    let tell = span("pub(super) async fn publish_and_tell<");
    assert!(source[tell].contains("unasked_now(&store, svc, slug, id)"));
    assert_eq!(
        source
            .matches("unasked(&cfg, &svc.ledger(slug), item_id)")
            .count(),
        1
    );
    assert!(source.contains("policy_hold(store, svc, slug, item_id, Action::Push)"));
    assert!(source.contains("        && cfg.pushes_for(item.work_stage())\n"));
    // An automatic push is read again right before it leaves raum and
    // before its pull request is opened; the developer's Allow is not.
    let open = span("async fn push_and_open(");
    assert_eq!(
        source[open]
            .matches("authority == PushAuthority::Automatic && !still()")
            .count(),
        2
    );
    assert!(source[answer.start..answer.end].contains("&|| true,"));
    // And the push itself is only in it, on record before it leaves raum.
    assert_eq!(source.matches("= push(common, dest, sha, ||").count(), 1);
    assert!(source.contains("subject.keep_receipt(svc, slug, &receipt(authority, false))"));
    // The handled stage pushes as automatic, the Allow as the developer's:
    // nothing else names an authority to push under.
    assert_eq!(source.matches("PushAuthority::Automatic,\n").count(), 1);
    assert_eq!(source.matches("PushAuthority::Owner,\n").count(), 1);
    assert!(source[calls[0]..publish.end].contains("PushAuthority::Automatic,\n"));
    assert!(source[calls[1]..answer.end].contains("PushAuthority::Owner,\n"));
}

/// A stage the developer let doppel handle: the committed fix is pushed and
/// its pull request opened without a question.
#[test]
fn a_handled_fix_is_pushed_without_a_question() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let env = Env::default();
        assert_eq!(
            f.publish_handled(&env, true).await,
            PublishOutcome::Opened(7)
        );
        assert_eq!(f.remote_head(&f.bare), Some(head.clone()));
        assert_eq!(env.prs(), 1);
        assert!(f.publish_duties().is_empty());
        assert!(f.questions().is_empty(), "{:?}", f.questions());
        assert_eq!(f.item().fix_pushed.as_deref(), Some(head.as_str()));
        // Once: a later turn's end pushes nothing more.
        assert_eq!(
            f.publish_handled(&env, true).await,
            PublishOutcome::Skipped("already pushed")
        );
        assert_eq!(f.pushes(), 1);
    });
}

/// Handled or not, a fix that changes CI, publishing or what agents read
/// still asks.
#[test]
fn a_handled_fix_that_changes_ci_still_asks() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit(".github/workflows/ci.yml", "on: push\n");
        let env = Env::default();
        assert_eq!(
            f.publish_handled(&env, true).await,
            PublishOutcome::Asked(head)
        );
        assert_eq!(f.remote_head(&f.bare), None);
        assert_eq!(env.prs(), 0);
    });
}

#[test]
fn a_fix_is_pushed_unasked_only_where_its_stage_is_handled() {
    let mut cfg = DoppelConfig {
        enabled: true,
        ..DoppelConfig::default()
    };
    let item = |watch: &str| DoppelItem {
        id: ITEM.into(),
        watch: Some(watch.into()),
        ..DoppelItem::default()
    };
    let ledger = |item: DoppelItem| raum_core::doppel::Ledger {
        items: vec![item],
        ..raum_core::doppel::Ledger::default()
    };
    // Before the setup: always the question.
    assert!(!unasked(&cfg, &ledger(item("ci")), ITEM));
    cfg.set_lifecycle(Lifecycle::default());
    // Test and maintenance are handled by default; review never is.
    assert!(unasked(&cfg, &ledger(item("ci")), ITEM));
    assert!(unasked(&cfg, &ledger(item("dependencies")), ITEM));
    assert!(!unasked(&cfg, &ledger(item("pull_requests")), ITEM));
    assert!(!unasked(&cfg, &ledger(item("deployments")), ITEM));
    // What asks first about the card itself.
    for card in [
        DoppelItem {
            outside_input: true,
            ..item("ci")
        },
        DoppelItem {
            fix_declined: true,
            ..item("ci")
        },
    ] {
        assert!(!unasked(&cfg, &ledger(card), ITEM));
    }
    let mut paused = ledger(item("ci"));
    paused.paused = true;
    assert!(!unasked(&cfg, &paused, ITEM));
    // Only told about tests: asks again.
    let mut told = cfg.clone();
    told.set_lifecycle(Lifecycle {
        test: Level::Tell,
        ..Lifecycle::default()
    });
    assert!(!unasked(&told, &ledger(item("ci")), ITEM));
    // Prepared: committed in the sandbox, then the question.
    told.set_lifecycle(Lifecycle {
        test: Level::Prepare,
        ..Lifecycle::default()
    });
    assert!(!unasked(&told, &ledger(item("ci")), ITEM));
    // Fixes the developer switched off stay off.
    let mut off = cfg.clone();
    off.fix = Autonomy::Ask;
    assert!(!unasked(&off, &ledger(item("ci")), ITEM));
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

/// The approved merge of doppel's own fix: only where the developer said
/// to merge that stage's work, and each guard alone holds it back.
#[test]
fn a_fix_is_merged_only_where_its_stage_is_merged_and_every_guard_holds() {
    use raum_core::doppel::{FactState, Ledger, MergedPr};
    let mut cfg = DoppelConfig {
        enabled: true,
        ..DoppelConfig::default()
    };
    let item = merge_ready;
    let ledger = |item: DoppelItem| Ledger {
        items: vec![item],
        ..Ledger::default()
    };
    let now = 10 * DAY_MS;
    let merges =
        |cfg: &DoppelConfig, ledger: &Ledger| merge_refusal(cfg, ledger, ITEM, now).is_none();
    // Before the setup, and where tests are only handled: never.
    assert!(!merges(&cfg, &ledger(item("ci"))));
    cfg.set_lifecycle(Lifecycle::default());
    assert!(
        !merges(&cfg, &ledger(item("ci"))),
        "handled stops at the pull request"
    );
    cfg.set_lifecycle(Lifecycle {
        test: Level::Merge,
        ..Lifecycle::default()
    });
    assert!(merges(&cfg, &ledger(item("ci"))));
    assert_eq!(
        mergeable_fixes(&cfg, &ledger(item("ci")), now),
        [selected()]
    );
    // Dependency fixes merge by default; production never, whatever was
    // set (a merge there can deploy).
    assert!(merges(&cfg, &ledger(item("dependencies"))));
    cfg.set_lifecycle(Lifecycle {
        test: Level::Merge,
        operate: Level::Merge,
        ..Lifecycle::default()
    });
    assert!(!merges(&cfg, &ledger(item("operations"))));
    // Each guard alone.
    let with_pr = |f: &dyn Fn(&mut FixPr)| {
        let mut card = item("ci");
        f(card.pr.as_mut().unwrap());
        ledger(card)
    };
    let held: Vec<(&str, Ledger)> = vec![
        ("red", with_pr(&|p| p.checks = "red".into())),
        ("pending", with_pr(&|p| p.checks = "pending".into())),
        ("closed", with_pr(&|p| p.state = "closed".into())),
        (
            "someone pushed",
            with_pr(&|p| p.head_sha = Some("f".repeat(40))),
        ),
        ("large", with_pr(&|p| p.additions = Some(SMALL_FIX_LINES))),
        ("size unknown", with_pr(&|p| p.deletions = None)),
        ("files unknown", with_pr(&|p| p.files.clear())),
        (
            "changes CI",
            with_pr(&|p| p.files.push(".github/workflows/ci.yml".into())),
        ),
        ("agent file", with_pr(&|p| p.files.push("AGENTS.md".into()))),
        (
            "taken over",
            ledger(DoppelItem {
                fix_taken_over: true,
                ..item("ci")
            }),
        ),
        (
            "declined",
            ledger(DoppelItem {
                fix_declined: true,
                ..item("ci")
            }),
        ),
        (
            "outside text",
            ledger(DoppelItem {
                outside_input: true,
                ..item("ci")
            }),
        ),
        (
            "pushed before receipts",
            ledger(DoppelItem {
                fix_push_receipt: None,
                ..item("ci")
            }),
        ),
        (
            "pushed on the developer's Allow",
            ledger(DoppelItem {
                fix_push_receipt: Some(receipt_of(PushAuthority::Owner)),
                ..item("ci")
            }),
        ),
    ];
    for (why, ledger) in &held {
        assert!(!merges(&cfg, ledger), "{why}");
    }
    // Something red on the default branch or in a deploy holds every merge.
    for key in ["ci:CI", "deployments:production"] {
        let mut red = ledger(item("ci"));
        red.facts.insert(key.into(), FactState::default());
        assert!(!merges(&cfg, &red), "{key}");
    }
    let mut security = ledger(item("ci"));
    security
        .facts
        .insert("security_alerts:4".into(), FactState::default());
    assert!(merges(&cfg, &security), "an alert is not red CI");
    // The day's cap counts its own merges only.
    let mut busy = ledger(item("ci"));
    for n in 0..OWN_MERGES_PER_DAY {
        busy.merged.push(MergedPr {
            number: n as u64,
            at_ms: now - DAY_MS / 2,
            fix: true,
            ..MergedPr::default()
        });
    }
    assert!(!merges(&cfg, &busy));
    for m in &mut busy.merged {
        m.fix = false;
    }
    assert!(merges(&cfg, &busy), "Dependabot merges do not count");
    let mut yesterday = ledger(item("ci"));
    yesterday.merged = vec![
        MergedPr {
            at_ms: now - DAY_MS - 1,
            fix: true,
            ..MergedPr::default()
        };
        OWN_MERGES_PER_DAY
    ];
    assert!(merges(&cfg, &yesterday));
}

#[test]
fn a_dependabot_update_waits_for_the_days_cap_and_anything_red() {
    let now = 10 * DAY_MS;
    let mut ledger = Ledger::default();
    assert_eq!(update_merge_refusal(&ledger, now), None);
    for n in 0..UPDATE_MERGES_PER_DAY as u64 {
        ledger.note_merged(n, &format!("u/{n}"), "bump", now - DAY_MS / 2);
    }
    assert!(
        update_merge_refusal(&ledger, now).is_some(),
        "the day's cap"
    );
    // Its own fixes do not count against the updates' cap, nor yesterday's.
    let mut other = Ledger::default();
    for n in 0..UPDATE_MERGES_PER_DAY as u64 {
        other.note_merged_fix(n, &format!("u/{n}"), "fix", now);
        other.note_merged(100 + n, &format!("u/{}", 100 + n), "bump", now - DAY_MS - 1);
    }
    assert_eq!(update_merge_refusal(&other, now), None);
    for key in ["ci:main", "deployments:production"] {
        let mut red = Ledger::default();
        red.facts
            .insert(key.into(), raum_core::doppel::FactState::default());
        assert!(update_merge_refusal(&red, now).is_some(), "{key}");
    }
    let mut alert = Ledger::default();
    alert.facts.insert(
        "security_alerts:4".into(),
        raum_core::doppel::FactState::default(),
    );
    assert_eq!(
        update_merge_refusal(&alert, now),
        None,
        "an alert is not red"
    );
}

#[test]
fn a_revert_is_told_from_what_git_and_github_write() {
    let title = "Bump serde from 1.0.1 to 1.0.2";
    // `git revert` of the squash commit, and GitHub's Revert button.
    assert!(reverts(
        "Revert \"Bump serde from 1.0.1 to 1.0.2 (#45)\"\n\nThis reverts commit abc.",
        45,
        title
    ));
    assert!(reverts(
        "Revert \"Bump serde from 1.0.1 to 1.0.2\" (#60)\n\nReverts ada/raum#45",
        45,
        title
    ));
    // A merge commit of the revert branch: the body names the PR.
    assert!(reverts(
        "Merge pull request #60 from ada/revert-45-x\n\nReverts ada/raum#45",
        45,
        "another title"
    ));
    assert!(!reverts("Bump serde from 1.0.1 to 1.0.2 (#45)", 45, title));
    assert!(!reverts("Reverts ada/raum#450", 45, title), "another PR");
    assert!(
        !reverts("Revert \"Bump tokio\"", 45, title),
        "another title"
    );
    assert!(
        !reverts("Revert \"\"", 45, ""),
        "no title matches everything"
    );
    // `git revert -m 1` of a group merged with a merge commit.
    let group = "Update 2 dependencies (#45, #46)";
    assert!(reverts(
        "Revert \"Merge pull request #70 from ada/doppel/dependency-updates-1\"",
        70,
        group
    ));
    assert!(!reverts(
        "Revert \"Merge pull request #700 from ada/x\"",
        70,
        group
    ));
}

// ---- what raum records of a push ----------------------------------------------

/// `gh` that never answers: raum quits while it waits for the pull request.
struct Hang;

impl PublishEnv for Hang {
    fn pull_request(
        &self,
        _common: &str,
        _dest: &Destination,
        _title: &str,
        _body: &str,
    ) -> impl Future<Output = Result<u64, String>> + Send {
        std::future::pending()
    }
}

/// Run `publication` until it waits for `gh`, then drop it, as quitting raum
/// does: what it did before that is all it did.
async fn cut_off<F: Future>(publication: F) {
    let waited = tokio::time::timeout(Duration::from_millis(50), publication).await;
    assert!(waited.is_err(), "the publication was not cut off");
}

/// An automatic push is on record as automatic before it leaves raum, with
/// exactly what went where, and then with the pull request it went into.
#[test]
fn a_handled_push_is_on_record_as_automatic_with_its_pull_request() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let env = Env::default();
        assert_eq!(
            f.publish_handled(&env, true).await,
            PublishOutcome::Opened(7)
        );
        let receipt = f.receipt();
        assert_eq!(
            receipt,
            PushReceipt {
                authority: PushAuthority::Automatic,
                item_id: ITEM.into(),
                // A local remote names no GitHub repository.
                repository: String::new(),
                destination: f.dest(),
                commit: head.clone(),
                confirmed: true,
                pull_request: Some(7),
                at_ms: receipt.at_ms,
            }
        );
        assert_eq!(f.item().fix_pushed.as_deref(), Some(head.as_str()));
    });
}

/// The developer's Allow approves that push and is on record as theirs: an
/// approval of one push is no approval to merge.
#[test]
fn an_allowed_push_is_on_record_as_the_developers() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        assert_eq!(f.allow(&env).await, hold::pushed(&head, 7));
        let receipt = f.receipt();
        assert_eq!(receipt.authority, PushAuthority::Owner);
        assert!(receipt.confirmed && receipt.is_for(ITEM, &f.dest(), &head));
        assert_eq!(receipt.pull_request, Some(7));
    });
}

/// The push reached the remote and raum quit before it saw it there. A push
/// on record before it left is raum's, under the authority on record; the
/// same commit there with no record has no authority raum can show, even
/// where the stage is handled. Neither is pushed twice.
#[test]
fn only_a_push_on_record_before_it_left_is_adopted_as_automatic() {
    let _path = path_lock();
    block_on(async {
        for recorded in [true, false] {
            let f = Fixture::new();
            let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
            if recorded {
                let intent = PushReceipt {
                    authority: PushAuthority::Automatic,
                    item_id: ITEM.into(),
                    destination: f.dest(),
                    commit: head.clone(),
                    ..PushReceipt::default()
                };
                f.svc.mutate(SLUG, |ledger, _| {
                    ledger.item_mut(ITEM).unwrap().fix_push_receipt = Some(intent);
                    true
                });
            }
            let spec = format!("{head}:refs/heads/{BRANCH}");
            git(
                &f.dir.join("repo"),
                &["push", "-q", f.bare.to_str().unwrap(), &spec],
            );
            let env = Env::default();
            assert_eq!(
                f.publish_handled(&env, true).await,
                PublishOutcome::Opened(7)
            );
            assert_eq!(f.pushes(), 1, "recorded: {recorded}");
            let authority = if recorded {
                PushAuthority::Automatic
            } else {
                PushAuthority::Unknown
            };
            let receipt = f.receipt();
            assert_eq!(receipt.authority, authority, "recorded: {recorded}");
            assert!(receipt.confirmed && receipt.is_for(ITEM, &f.dest(), &head));
            assert_eq!(receipt.pull_request, Some(7));
        }
    });
}

/// raum quit after its automatic push reached the remote and before the
/// pull request: started again, it opens the pull request without a second
/// push, still on record as automatic.
#[test]
fn an_automatic_publication_cut_off_resumes_as_automatic_without_a_second_push() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        cut_off(f.publish_handled(&Hang, true)).await;
        assert_eq!(f.remote_head(&f.bare), Some(head.clone()));
        let receipt = f.receipt();
        assert_eq!(receipt.authority, PushAuthority::Automatic);
        assert!(receipt.confirmed);
        assert_eq!(receipt.pull_request, None);
        assert_eq!(f.item().fix_pushed, None);
        let env = Env::default();
        assert_eq!(
            f.publish_handled(&env, true).await,
            PublishOutcome::Opened(7)
        );
        assert_eq!(f.pushes(), 1);
        assert_eq!(env.prs(), 1);
        let receipt = f.receipt();
        assert_eq!(receipt.authority, PushAuthority::Automatic);
        assert_eq!(receipt.pull_request, Some(7));
        assert_eq!(f.item().fix_pushed.as_deref(), Some(head.as_str()));
    });
}

/// The same cut-off push, started again where the setup no longer handles
/// the stage: the fix asks, and the developer's Allow finishes it as
/// theirs. A resumed publication never keeps a broader authority.
#[test]
fn an_automatic_publication_cut_off_and_then_allowed_is_the_developers() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        cut_off(f.publish_handled(&Hang, true)).await;
        let env = Env::default();
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        assert_eq!(f.allow(&env).await, hold::pushed(&head, 7));
        assert_eq!(f.pushes(), 1);
        let receipt = f.receipt();
        assert_eq!(receipt.authority, PushAuthority::Owner);
        assert_eq!(receipt.pull_request, Some(7));
    });
}

/// raum quit after the push the developer allowed reached the remote. The
/// setup now handles the stage: started again, the publication finishes
/// without asking and without a second push, and stays the developer's.
#[test]
fn an_allowed_publication_cut_off_never_resumes_as_automatic() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
        let duty = f.publish_duties().remove(0);
        cut_off(answer(&f.svc, &Hang, SLUG, &duty.id, true)).await;
        assert_eq!(f.remote_head(&f.bare), Some(head.clone()));
        assert_eq!(f.receipt().authority, PushAuthority::Owner);
        let env = Env::default();
        assert_eq!(
            f.publish_handled(&env, true).await,
            PublishOutcome::Opened(7)
        );
        assert_eq!(f.pushes(), 1);
        assert_eq!(env.prs(), 1);
        let receipt = f.receipt();
        assert_eq!(receipt.authority, PushAuthority::Owner);
        assert_eq!(receipt.pull_request, Some(7));
    });
}

/// Task 2.2: what changes between a fix's turn end and its push, read as
/// the app reads it (`unasked_now`, on a configuration where the card's
/// stage is handled). The first read finds the push unasked, the change
/// lands right after it, and the read right before the push leaves raum
/// holds it: the commit stays in the fix's worktree, nothing reaches the
/// remote or GitHub, nothing is on record as pushed, and the developer is
/// asked instead. A key the committed file cannot read is caught by the
/// shared decision alone. Each case alone; the control pushes.
#[test]
fn a_change_after_the_turn_ended_holds_the_automatic_push_and_asks() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    type Change = fn(&Fixture, &Mutex<ConfigStore>);
    fn doppel(config: &Mutex<ConfigStore>, change: impl FnOnce(&mut DoppelConfig)) {
        let store = config.lock().unwrap();
        let mut settings = store.read_config().unwrap();
        change(&mut settings.doppel);
        store.write_config(&settings).unwrap();
    }
    fn card(f: &Fixture, change: impl FnOnce(&mut DoppelItem)) {
        f.svc.mutate(SLUG, |ledger, _| {
            change(ledger.item_mut(ITEM).unwrap());
            true
        });
    }
    fn overlay(f: &Fixture, text: &str) {
        std::fs::write(f.dir.join("repo").join(".raum.toml"), text).unwrap();
    }
    fn paused(f: &Fixture, _: &Mutex<ConfigStore>) {
        f.svc.mutate(SLUG, |ledger, _| {
            ledger.paused = true;
            true
        });
    }
    let changes: [(&str, Change); 10] = [
        ("doppel is off", |_, c| doppel(c, |d| d.enabled = false)),
        ("fixes ask first", |_, c| {
            doppel(c, |d| d.fix = Autonomy::Ask);
        }),
        ("the stage is only prepared", |_, c| {
            doppel(c, |d| d.lifecycle.as_mut().unwrap().build = Level::Prepare);
        }),
        ("the project is paused", paused),
        ("the developer took it over", |f, _| {
            card(f, |i| i.fix_taken_over = true);
        }),
        ("the developer said no to its push", |f, _| {
            card(f, |i| i.fix_declined = true);
        }),
        ("it came from outside text", |f, _| {
            card(f, |i| i.outside_input = true);
        }),
        ("the overlay cannot be read", |f, _| {
            overlay(f, "[doppel\nfix = ");
        }),
        ("a key of the overlay does not read", |f, _| {
            overlay(f, "[doppel]\nfix = \"sometimes\"\n");
        }),
        ("nothing", |_, _| {}),
    ];
    let _path = path_lock();
    block_on(async {
        for (why, change) in changes {
            let f = Fixture::new();
            let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
            let config = merging_config(&f.dir.join("config"), &f.dir.join("repo"));
            let reads = AtomicUsize::new(0);
            let handled = || {
                let unasked = config
                    .lock()
                    .is_ok_and(|store| unasked_now(&store, &f.svc, SLUG, ITEM));
                if reads.fetch_add(1, SeqCst) == 0 {
                    assert!(unasked, "{why}: unasked when the turn ended");
                    change(&f, &config);
                }
                unasked
            };
            let env = Env::default();
            let kind = PublishKind::Fix(ITEM.into());
            let outcome = publish(&f.svc, &env, SLUG, &kind, &handled).await;
            if why == "nothing" {
                assert_eq!(outcome, PublishOutcome::Opened(7), "the control pushes");
                assert_eq!((f.pushes(), env.prs()), (1, 1));
                // Read when chosen, before the push, before the pull request.
                assert_eq!(reads.load(SeqCst), 3);
                assert_eq!(f.receipt().authority, PushAuthority::Automatic);
                continue;
            }
            assert_eq!(outcome, PublishOutcome::Asked(head.clone()), "{why}");
            assert_eq!(reads.load(SeqCst), 2, "{why}: read again before the push");
            assert_eq!(f.remote_head(&f.bare), None, "{why}: nothing on the remote");
            assert_eq!((f.pushes(), env.prs()), (0, 0), "{why}");
            assert_eq!(f.item().fix_push_receipt, None, "{why}: no push on record");
            assert_eq!(f.item().fix_pushed, None, "{why}");
            assert_eq!(f.publish_duties().len(), 1, "{why}: asked once");
            // The commit stays where the fix made it.
            assert_eq!(git(&f.wt, &["rev-parse", "HEAD"]), head, "{why}");
        }
    });
}

/// The decision on the push, read now, as the app asks it: only where the
/// setup handles the card's stage and nothing about the card or a settings
/// file holds it.
#[test]
fn the_push_is_decided_on_what_the_files_and_the_ledger_say_now() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let root = dir.join("repo");
    std::fs::create_dir(&root).unwrap();
    let svc = DoppelService::with_root(&dir.join("state"));
    let config = merging_config(&dir.join("config"), &root);
    let store = config.lock().unwrap();
    // A fix that ran where it could not push: raum recorded where it goes.
    let pushed = merge_ready("ci");
    assert!(pushed.fix_destination.is_some());
    svc.mutate(SLUG, |ledger, _| {
        ledger.items = vec![pushed.clone()];
        true
    });
    assert!(unasked_now(&store, &svc, SLUG, ITEM));
    assert_eq!(policy_hold(&store, &svc, SLUG, ITEM, Action::Push), None);
    // A card that is gone, or a project raum does not know, is held.
    assert!(policy_hold(&store, &svc, SLUG, "bb0002", Action::Push).is_some());
    assert!(!unasked_now(&store, &svc, "nosuch", ITEM));
    // A fix that ran where it could push is never raum's to push.
    svc.mutate(SLUG, |ledger, _| {
        ledger.item_mut(ITEM).unwrap().fix_destination = None;
        true
    });
    assert!(policy_hold(&store, &svc, SLUG, ITEM, Action::Push).is_some());
    svc.mutate(SLUG, |ledger, _| {
        ledger.items = vec![pushed.clone()];
        true
    });
    // A key the committed file cannot read holds it; the lenient read
    // alone would not.
    std::fs::write(root.join(".raum.toml"), "[doppel]\nfix = \"sometimes\"\n").unwrap();
    assert!(unasked(
        &config_for_project(&store, SLUG),
        &svc.ledger(SLUG),
        ITEM
    ));
    assert!(!unasked_now(&store, &svc, SLUG, ITEM));
    std::fs::remove_file(root.join(".raum.toml")).unwrap();
    assert!(unasked_now(&store, &svc, SLUG, ITEM));
}

// ---- merging its own fix --------------------------------------------------------

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const PR_URL: &str = "https://github.com/acme/app/pull/52";
const REPLACEMENT_URL: &str = "https://github.com/acme/app/pull/53";

/// Where the fix goes, on GitHub.
fn github_dest() -> Destination {
    Destination {
        url: "https://github.com/acme/app.git".into(),
        branch: BRANCH.into(),
        base: "main".into(),
    }
}

/// The fix's pull request #52, open and green at the commit raum pushed.
fn green_pr() -> FixPr {
    FixPr {
        number: 52,
        url: PR_URL.into(),
        state: "open".into(),
        checks: "green".into(),
        head_sha: Some(HEAD.into()),
        additions: Some(12),
        deletions: Some(3),
        files: vec!["src/parser.rs".into()],
        ..FixPr::default()
    }
}

/// raum's record of pushing `HEAD` for the fix under `authority` and
/// opening #52.
fn receipt_of(authority: PushAuthority) -> PushReceipt {
    PushReceipt {
        authority,
        item_id: ITEM.into(),
        repository: "github.com/acme/app".into(),
        destination: github_dest(),
        commit: HEAD.into(),
        confirmed: true,
        pull_request: Some(52),
        at_ms: 1,
    }
}

/// A card from `watch` whose fix raum pushed on its own and whose pull
/// request is green: doppel merges it where its stage is merged.
fn merge_ready(watch: &str) -> DoppelItem {
    DoppelItem {
        id: ITEM.into(),
        title: "Key the cache by tenant".into(),
        watch: Some(watch.into()),
        status: ItemStatus::Landed,
        dispatched: true,
        fix_branch: Some(BRANCH.into()),
        fix_destination: Some(github_dest()),
        fix_pushed: Some(HEAD.into()),
        fix_push_receipt: Some(receipt_of(PushAuthority::Automatic)),
        pr: Some(green_pr()),
        ..DoppelItem::default()
    }
}

/// What doppel selects to merge for [`merge_ready`].
fn selected() -> MergeTarget {
    MergeTarget {
        item_id: ITEM.into(),
        number: 52,
        url: PR_URL.into(),
        head: HEAD.into(),
    }
}

/// doppel on, fixing on its own, with Build and Test merged.
fn merging_cfg() -> DoppelConfig {
    DoppelConfig {
        enabled: true,
        fix: Autonomy::Auto,
        lifecycle: Some(Lifecycle {
            build: Level::Merge,
            test: Level::Merge,
            ..Lifecycle::default()
        }),
        ..DoppelConfig::default()
    }
}

/// raum's configuration in `at`: project `SLUG` at `root`, and doppel as
/// [`merging_cfg`] says.
fn merging_config(at: &Path, root: &Path) -> Arc<Mutex<ConfigStore>> {
    let store = ConfigStore::new(at);
    store.ensure_layout().unwrap();
    let mut project = raum_core::project::project_with_defaults("P", root.to_path_buf());
    project.slug = SLUG.into();
    store.write_project(&project).unwrap();
    let mut settings = store.read_config().unwrap();
    settings.doppel = merging_cfg();
    store.write_config(&settings).unwrap();
    Arc::new(Mutex::new(store))
}

fn one(item: DoppelItem) -> Ledger {
    Ledger {
        items: vec![item],
        ..Ledger::default()
    }
}

/// The owner's rule: doppel merges its own fix only on proof that raum
/// pushed exactly that commit on its own and opened exactly that pull
/// request. A push the developer allowed, one from before receipts, or a
/// record of any other push stays with the developer, even where the stage
/// is merged.
#[test]
fn only_a_recorded_automatic_push_of_that_commit_and_pull_request_merges() {
    let cfg = merging_cfg();
    let now = 10 * DAY_MS;
    let approved = merge_decision(&cfg, &one(merge_ready("ci")), &selected(), now);
    assert_eq!(approved.map(|a| a.target().clone()), Ok(selected()));
    type ReceiptChange = fn(&mut PushReceipt);
    let changes: [(&str, ReceiptChange); 11] = [
        ("allowed", |r| r.authority = PushAuthority::Owner),
        ("unknown", |r| r.authority = PushAuthority::Unknown),
        ("not on the remote", |r| r.confirmed = false),
        ("no pull request", |r| r.pull_request = None),
        ("another pull request", |r| r.pull_request = Some(51)),
        ("another commit", |r| r.commit = "f".repeat(40)),
        ("another card", |r| r.item_id = "bb0002".into()),
        ("another branch", |r| r.destination.branch = "x".into()),
        ("another remote", |r| r.destination.url = "x".into()),
        ("another repository", |r| r.repository = "x/y/z".into()),
        ("a local remote", |r| r.repository.clear()),
    ];
    let mut before = merge_ready("ci");
    before.fix_push_receipt = None;
    let mut nowhere = merge_ready("ci");
    nowhere.fix_destination = None;
    let mut held = vec![
        ("pushed before receipts", before),
        ("no destination", nowhere),
    ];
    for (why, change) in changes {
        let mut item = merge_ready("ci");
        change(item.fix_push_receipt.as_mut().unwrap());
        held.push((why, item));
    }
    for (why, item) in held {
        let ledger = one(item);
        assert!(
            merge_decision(&cfg, &ledger, &selected(), now).is_err(),
            "{why}"
        );
        assert!(merge_refusal(&cfg, &ledger, ITEM, now).is_some(), "{why}");
        assert!(mergeable_fixes(&cfg, &ledger, now).is_empty(), "{why}");
    }
}

/// The design's first fix: a card that was gone made the final check find
/// nothing against the merge. Now nothing approves a target the ledger does
/// not hold exactly: not a card that is gone, and not another pull request
/// that took its place under the same card, however eligible on its own.
#[test]
fn the_final_check_approves_exactly_the_selected_target_or_nothing() {
    let cfg = merging_cfg();
    let now = 10 * DAY_MS;
    let gone = Ledger::default();
    assert_eq!(
        merge_decision(&cfg, &gone, &selected(), now),
        Err("the fix is gone")
    );
    assert_eq!(
        merge_refusal(&cfg, &gone, ITEM, now),
        Some("the fix is gone")
    );
    // Another pull request took its place, eligible on its own.
    let mut replaced = merge_ready("ci");
    replaced.pr = Some(FixPr {
        number: 53,
        url: REPLACEMENT_URL.into(),
        ..green_pr()
    });
    replaced.fix_push_receipt.as_mut().unwrap().pull_request = Some(53);
    let replaced = one(replaced);
    assert_eq!(
        merge_decision(&cfg, &replaced, &selected(), now),
        Err("another pull request took its place")
    );
    let replacement = MergeTarget {
        number: 53,
        url: REPLACEMENT_URL.into(),
        ..selected()
    };
    assert!(merge_decision(&cfg, &replaced, &replacement, now).is_ok());
    // The same number elsewhere, another head or none, another card.
    let ready = one(merge_ready("ci"));
    let elsewhere = MergeTarget {
        url: "https://github.com/other/app/pull/52".into(),
        ..selected()
    };
    let moved = MergeTarget {
        head: "f".repeat(40),
        ..selected()
    };
    let headless = MergeTarget {
        head: String::new(),
        ..selected()
    };
    let other_card = MergeTarget {
        item_id: "bb0002".into(),
        ..selected()
    };
    for target in [elsewhere, moved, headless, other_card] {
        assert!(
            merge_decision(&cfg, &ready, &target, now).is_err(),
            "{target:?}"
        );
    }
    // A pull request's repository is read from its own URL, exactly.
    assert_eq!(
        pr_repository(PR_URL, 52).as_deref(),
        Some("github.com/acme/app")
    );
    assert_eq!(
        pr_repository("https://GitHub.com/Acme/App/pull/52", 52).as_deref(),
        Some("github.com/acme/app")
    );
    assert_eq!(pr_repository(PR_URL, 53), None);
    assert_eq!(
        pr_repository("http://github.com/acme/app/pull/52", 52),
        None
    );
    assert_eq!(
        pr_repository("https://github.com/acme/app/issues/52", 52),
        None
    );
    assert_eq!(
        pr_repository("https://github.com/acme/app/pull/52/x", 52),
        None
    );
    assert_eq!(pr_repository("https://github.com//app/pull/52", 52), None);
    assert_eq!(
        repository_of("https://github.com/acme/app.git"),
        "github.com/acme/app"
    );
    assert_eq!(
        repository_of("git@github.com:Acme/App.git"),
        "github.com/acme/app"
    );
    assert_eq!(repository_of("/tmp/remote.git"), "");
}

/// A committed `.raum.toml` that is there but cannot be read is not read
/// as absent: what it may have lowered is unknown.
#[test]
fn a_committed_overlay_that_cannot_be_read_is_not_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let store = ConfigStore::new(tmp.path().join("config"));
    let file = root.join(".raum.toml");
    assert!(matches!(current_overlay(&store, &root), Ok(None)), "absent");
    std::fs::write(&file, "[doppel]\nfix = \"ask\"\n").unwrap();
    assert!(
        matches!(current_overlay(&store, &root), Ok(Some(_))),
        "read"
    );
    std::fs::write(&file, "[doppel\nfix = ").unwrap();
    assert_eq!(
        current_overlay(&store, &root).err(),
        Some(UnreadableOverlay)
    );
    // A link to nothing is there, and cannot be read.
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(root.join("missing"), &file).unwrap();
    assert_eq!(
        current_overlay(&store, &root).err(),
        Some(UnreadableOverlay)
    );
}

// ---- merging through GitHub -----------------------------------------------------

/// GitHub as these tests set it. Like `gh`, it asks `allowed` before it
/// waits for a slot and again right before the merge; `wait` is what
/// changes in between. A merge is sent only when both said yes.
struct FakeGitHub {
    wait: Box<dyn Fn() + Send + Sync>,
    asked: Mutex<Vec<MergeTarget>>,
    sent: Mutex<Vec<MergeTarget>>,
}

impl FakeGitHub {
    fn new(wait: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            wait: Box::new(wait),
            asked: Mutex::default(),
            sent: Mutex::default(),
        }
    }

    /// The merges doppel asked for.
    fn asked(&self) -> Vec<MergeTarget> {
        self.asked.lock().unwrap().clone()
    }

    /// The merges GitHub received.
    fn sent(&self) -> Vec<MergeTarget> {
        self.sent.lock().unwrap().clone()
    }
}

impl MergeEnv for FakeGitHub {
    fn merge_fix(
        &self,
        _root: &Path,
        target: &MergeTarget,
        allowed: impl Fn() -> bool + Send + Sync,
    ) -> impl Future<Output = Result<DependabotMergeOutcome, String>> + Send {
        self.asked.lock().unwrap().push(target.clone());
        let merged = allowed() && {
            (self.wait)();
            allowed()
        };
        if merged {
            self.sent.lock().unwrap().push(target.clone());
        }
        let outcome = if merged {
            DependabotMergeOutcome::Merged
        } else {
            DependabotMergeOutcome::Waiting
        };
        async move { Ok(outcome) }
    }
}

/// A project whose fix may be merged: raum's configuration with doppel
/// merging Build and Test there ([`merging_config`]), its root, and the
/// card in its ledger.
struct Merging {
    _dir: tempfile::TempDir,
    root: PathBuf,
    svc: DoppelService,
    config: Arc<Mutex<ConfigStore>>,
}

impl Merging {
    fn new(item: DoppelItem) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let root = dir.join("repo");
        std::fs::create_dir(&root).unwrap();
        let svc = DoppelService::with_root(&dir.join("state"));
        svc.mutate(SLUG, |ledger, now| {
            ledger.items.push(DoppelItem {
                created_at_ms: now,
                updated_at_ms: now,
                ..item
            });
            true
        });
        let config = merging_config(&dir.join("config"), &root);
        Self {
            _dir: tmp,
            root,
            svc,
            config,
        }
    }

    /// What a change while GitHub waits may reach.
    fn meanwhile(&self) -> Meanwhile {
        Meanwhile {
            svc: self.svc.clone(),
            config: self.config.clone(),
            root: self.root.clone(),
        }
    }

    /// One beat's merge of doppel's own fix, selected with what it read.
    async fn merge(&self, github: &FakeGitHub) {
        let cfg = config_for_project(&self.config.lock().unwrap(), SLUG);
        self.svc
            .merge_own_fix_with(github, &self.config, SLUG, &self.root, &cfg)
            .await;
    }
}

/// What a test changes while GitHub waits for a slot.
struct Meanwhile {
    svc: DoppelService,
    config: Arc<Mutex<ConfigStore>>,
    root: PathBuf,
}

impl Meanwhile {
    fn ledger(&self, f: impl FnOnce(&mut Ledger)) {
        self.svc.mutate(SLUG, |ledger, _| {
            f(ledger);
            true
        });
    }

    fn card(&self, f: impl FnOnce(&mut DoppelItem)) {
        self.ledger(|ledger| f(ledger.item_mut(ITEM).unwrap()));
    }

    fn project(&self, f: impl FnOnce(&mut ProjectConfig)) {
        let store = self.config.lock().unwrap();
        let mut project = store.read_project(SLUG).unwrap().unwrap();
        f(&mut project);
        store.write_project(&project).unwrap();
    }

    fn doppel(&self, f: impl FnOnce(&mut DoppelConfig)) {
        let store = self.config.lock().unwrap();
        let mut settings = store.read_config().unwrap();
        f(&mut settings.doppel);
        store.write_config(&settings).unwrap();
    }

    fn overlay(&self, text: &str) {
        std::fs::write(self.root.join(".raum.toml"), text).unwrap();
    }
}

/// A fix pushed on its own, open and green at that commit: one beat sends
/// exactly one merge of exactly the selected pull request and head, says so
/// on the fix's job, and the next beat sends nothing more.
#[test]
fn a_valid_merge_is_sent_once_for_exactly_the_selected_pull_request() {
    let m = Merging::new(merge_ready("ci"));
    let github = FakeGitHub::new(|| {});
    block_on(m.merge(&github));
    assert_eq!(github.sent(), [selected()]);
    let ledger = m.svc.ledger(SLUG);
    assert_eq!(ledger.fixes_merged_since(0), 1);
    let item = ledger.items.iter().find(|i| i.id == ITEM).unwrap();
    assert_eq!(item.pr.as_ref().map(|pr| pr.state.as_str()), Some("merged"));
    let told: Vec<String> = m
        .svc
        .thread(SLUG, 50)
        .into_iter()
        .filter(|t| t.role == ThreadRole::Event && t.item_id.as_deref() == Some(ITEM))
        .map(|t| t.text)
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("Merged #52 "), "{told:?}");
    block_on(m.merge(&github));
    assert_eq!(github.asked().len(), 1);
    assert_eq!(github.sent().len(), 1);
}

/// Task 1.4: whatever changes while GitHub waits for a slot, between the
/// selection and the merge, is read again right before the merge and sends
/// nothing. Each case alone; zero writes in each.
#[test]
fn nothing_is_merged_when_the_selected_fix_changes_while_github_waits() {
    fn pr(item: &mut DoppelItem) -> &mut FixPr {
        item.pr.as_mut().unwrap()
    }
    fn gone(m: &Meanwhile) {
        m.ledger(|l| l.items.clear());
    }
    fn moved(m: &Meanwhile) {
        m.project(|p| p.root_path.push("elsewhere"));
    }
    fn hidden(m: &Meanwhile) {
        m.project(|p| p.hidden = true);
    }
    fn paused(m: &Meanwhile) {
        m.ledger(|l| l.paused = true);
    }
    fn off(m: &Meanwhile) {
        m.doppel(|d| d.enabled = false);
    }
    fn handled(m: &Meanwhile) {
        m.doppel(|d| d.lifecycle.as_mut().unwrap().test = Level::Handle);
    }
    fn unreadable(m: &Meanwhile) {
        m.overlay("[doppel\nfix = ");
    }
    fn lowered(m: &Meanwhile) {
        m.overlay("[doppel]\nfix = \"ask\"\n");
    }
    // The lenient read drops the key; the shared decision holds on it.
    fn unread_key(m: &Meanwhile) {
        m.overlay("[doppel]\nfix = \"sometimes\"\n");
    }
    fn replaced(m: &Meanwhile) {
        m.card(|i| {
            i.pr = Some(FixPr {
                number: 53,
                url: REPLACEMENT_URL.into(),
                ..green_pr()
            });
            i.fix_push_receipt.as_mut().unwrap().pull_request = Some(53);
        });
    }
    fn pushed_to(m: &Meanwhile) {
        m.card(|i| pr(i).head_sha = Some("f".repeat(40)));
    }
    fn pending(m: &Meanwhile) {
        m.card(|i| pr(i).checks = "pending".into());
    }
    fn changes_ci(m: &Meanwhile) {
        m.card(|i| pr(i).files.push(".github/workflows/ci.yml".into()));
    }
    fn allowed(m: &Meanwhile) {
        m.card(|i| {
            let receipt = i.fix_push_receipt.as_mut().unwrap();
            receipt.authority = PushAuthority::Owner;
        });
    }
    fn taken_over(m: &Meanwhile) {
        m.card(|i| i.fix_taken_over = true);
    }
    type DuringWait = fn(&Meanwhile);
    let changes: [(&str, DuringWait); 16] = [
        ("the card is gone", gone),
        ("the project moved", moved),
        ("the project is hidden", hidden),
        ("the project is paused", paused),
        ("doppel is off", off),
        ("the stage is only handled", handled),
        ("the overlay cannot be read", unreadable),
        ("the overlay asks before fixes", lowered),
        ("a key of the overlay does not read", unread_key),
        ("another pull request took its place", replaced),
        ("someone pushed to it", pushed_to),
        ("its checks are pending again", pending),
        ("it changes CI now", changes_ci),
        ("the push record is the developer's", allowed),
        ("the developer took it over", taken_over),
        ("nothing", |_| {}),
    ];
    for (why, change) in changes {
        let m = Merging::new(merge_ready("ci"));
        let meanwhile = m.meanwhile();
        let github = FakeGitHub::new(move || change(&meanwhile));
        block_on(m.merge(&github));
        assert_eq!(github.asked(), [selected()], "{why}: selected first");
        if why == "nothing" {
            assert_eq!(github.sent(), [selected()], "the control merges");
            continue;
        }
        assert!(github.sent().is_empty(), "{why}: nothing is sent");
        let ledger = m.svc.ledger(SLUG);
        assert_eq!(ledger.fixes_merged_since(0), 0, "{why}");
        assert!(
            m.svc
                .thread(SLUG, 50)
                .iter()
                .all(|t| !t.text.starts_with("Merged ")),
            "{why}"
        );
    }
}

/// The destination of the end-to-end test: a GitHub URL on a host that
/// cannot resolve, which the repository's own git config sends to the bare
/// fixture.
const REWRITTEN: &str = "https://github.invalid/acme/app.git";

/// From the push to the merge, with git and the publisher as they are and
/// only GitHub faked: the push raum makes on its own where the stage is
/// handled proves its merge; the same fix pushed on the developer's Allow
/// is never merged on its own, though its stage is merged. Nothing leaves
/// the machine: the publisher's own git is shown to send the GitHub URL to
/// the bare fixture before anything is pushed.
#[test]
fn only_the_push_raum_made_on_its_own_proves_a_merge() {
    let _path = path_lock();
    block_on(async {
        for allowed in [false, true] {
            let f = Fixture::new();
            let repo = f.dir.join("repo");
            let rule = format!("url.{}.insteadOf", f.bare.display());
            git(&repo, &["config", &rule, REWRITTEN]);
            let common = git_common_dir(&f.wt.to_string_lossy()).unwrap();
            let args = ["ls-remote", "--get-url", REWRITTEN];
            let url = git_at(&common, &args).unwrap();
            assert_eq!(
                String::from_utf8_lossy(&url.stdout).trim(),
                f.bare.to_str().unwrap()
            );
            let dest = Destination {
                url: REWRITTEN.into(),
                ..f.dest()
            };
            f.svc.mutate(SLUG, |ledger, _| {
                ledger.item_mut(ITEM).unwrap().fix_destination = Some(dest);
                true
            });
            let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
            let env = Env::default();
            if allowed {
                assert_eq!(f.publish().await, PublishOutcome::Asked(head.clone()));
                assert_eq!(f.allow(&env).await, hold::pushed(&head, 7));
            } else {
                assert_eq!(
                    f.publish_handled(&env, true).await,
                    PublishOutcome::Opened(7)
                );
            }
            assert_eq!(f.remote_head(&f.bare), Some(head.clone()));
            assert_eq!(f.receipt().repository, "github.invalid/acme/app");
            // The beat's poll: its pull request, green at the commit pushed.
            let polled = FixPr {
                number: 7,
                url: "https://github.invalid/acme/app/pull/7".into(),
                state: "open".into(),
                checks: "green".into(),
                head_sha: Some(head.clone()),
                additions: Some(1),
                deletions: Some(0),
                files: vec!["src/cache.rs".into()],
                ..FixPr::default()
            };
            let prs = [(BRANCH.to_string(), polled.clone())];
            f.svc.mutate(SLUG, |ledger, now| {
                !ledger.note_fix_prs(&prs, now).is_empty()
            });
            let config = merging_config(&f.dir.join("config"), &repo);
            let cfg = config_for_project(&config.lock().unwrap(), SLUG);
            let github = FakeGitHub::new(|| {});
            f.svc
                .merge_own_fix_with(&github, &config, SLUG, &repo, &cfg)
                .await;
            if allowed {
                assert!(github.asked().is_empty(), "allowed: never selected");
                assert_eq!(
                    merge_refusal(&cfg, &f.svc.ledger(SLUG), ITEM, now_ms()),
                    Some("raum did not push it on its own")
                );
            } else {
                let target = MergeTarget {
                    item_id: ITEM.into(),
                    number: 7,
                    url: polled.url.clone(),
                    head: head.clone(),
                };
                assert_eq!(github.sent(), [target]);
            }
        }
    });
}

// ---- pushes and merges as attempts (`delegation::publication`) -------------------

/// The card's attempts of `action`, oldest first.
fn attempts(svc: &DoppelService, action: AttemptAction) -> Vec<Attempt> {
    svc.store().attempts_of(SLUG, &card_subject(ITEM), action)
}

/// What attempt `id`'s receipts record, oldest first.
fn effects(svc: &DoppelService, id: i64) -> Vec<ReceiptEffect> {
    svc.store()
        .attempt_receipts(SLUG, id)
        .into_iter()
        .map(|r| r.effect)
        .collect()
}

/// How many pushes or merges launched in the project.
fn launches(svc: &DoppelService) -> usize {
    svc.store()
        .receipts_since(SLUG, 0)
        .iter()
        .filter(|r| r.effect == ReceiptEffect::Launched)
        .count()
}

/// An automatic push of the fix's `head` that launched, after which raum
/// stopped: what the push left, uncertain. Returns its attempt's id.
fn push_left_by_a_stop(f: &Fixture, head: &str) -> i64 {
    let common = git_common_dir(&f.wt.to_string_lossy()).unwrap();
    let repository = publication::checkout_of(&common);
    let claimed = publication::claim_push(
        f.svc.store(),
        SLUG,
        repository.clone(),
        ITEM,
        &f.dest(),
        head,
        false,
        1,
    );
    let mut claim = match claimed {
        Publication::Start(claim) => *claim,
        other => panic!("not claimed: {other:?}"),
    };
    let evidence = Evidence {
        commit: Some(head.to_string()),
        ..Evidence::default()
    };
    assert!(publication::launch(&mut claim, &repository, &evidence, 2));
    let id = claim.attempt().id;
    // raum stops while it pushes: the claim is never settled.
    drop(claim);
    assert_eq!(
        f.svc.store().attempt(SLUG, id).unwrap().state,
        AttemptState::Uncertain
    );
    id
}

/// One push per card, branch and commit, whoever asks: launched right
/// before it leaves raum, verified once the remote shows the commit, and
/// asked for again it starts nothing.
#[test]
fn a_push_is_one_attempt_verified_by_the_remote() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let env = Env::default();
        assert_eq!(
            f.publish_handled(&env, true).await,
            PublishOutcome::Opened(7)
        );
        assert_eq!(
            f.publish_handled(&env, true).await,
            PublishOutcome::Skipped("already pushed")
        );
        let pushes = attempts(&f.svc, AttemptAction::Push);
        assert_eq!(pushes.len(), 1, "{pushes:?}");
        let push = &pushes[0];
        assert_eq!(push.key(), publication::push_key(ITEM, &f.dest(), &head));
        assert_eq!(push.state, AttemptState::Verified);
        assert_eq!(push.launched_by, Some(DecisionMode::Automatic));
        assert_eq!(push.evidence.commit.as_deref(), Some(head.as_str()));
        assert_eq!(
            effects(&f.svc, push.id),
            [ReceiptEffect::Launched, ReceiptEffect::Verified]
        );
        assert_eq!((f.pushes(), env.prs()), (1, 1));
    });
}

/// A push that launched and shows nothing (raum stopped while it ran, or a
/// restart cancelled it without seeing it) is never made again on doppel's
/// own, wherever the setup handles the stage: the developer is asked, and
/// their Allow is the one try again.
#[test]
fn a_push_that_may_have_left_is_not_made_again_on_doppels_own() {
    let _path = path_lock();
    block_on(async {
        for cancelled in [false, true] {
            let f = Fixture::new();
            let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
            let left = push_left_by_a_stop(&f, &head);
            if cancelled {
                let unseen = Settlement::new(AttemptState::Cancelled, DecisionMode::Recovery)
                    .note("the project points at another repository now");
                f.svc
                    .store()
                    .settle_attempt(SLUG, left, &unseen, 3)
                    .unwrap();
            }
            let env = Env::default();
            assert_eq!(
                f.publish_handled(&env, true).await,
                PublishOutcome::Asked(head.clone()),
                "cancelled: {cancelled}"
            );
            assert_eq!(f.remote_head(&f.bare), None);
            assert_eq!((f.pushes(), env.prs()), (0, 0));
            assert_eq!(launches(&f.svc), 1, "nothing launched again");
            // The developer's Allow pushes it, once, as theirs.
            assert_eq!(f.allow(&env).await, hold::pushed(&head, 7));
            assert_eq!(f.pushes(), 1);
            let pushes = attempts(&f.svc, AttemptAction::Push);
            let last = pushes.last().unwrap();
            assert_eq!(last.state, AttemptState::Verified);
            assert_eq!(last.launched_by, Some(DecisionMode::Owner));
            assert_ne!(last.id, left);
            assert_eq!(launches(&f.svc), 2);
        }
    });
}

/// The push reached the remote and raum stopped before it saw it there:
/// the remote showing exactly the commit raum recorded it was about to push
/// adopts the attempt, and nothing is pushed twice.
#[test]
fn a_push_the_remote_shows_is_adopted_and_not_made_again() {
    let _path = path_lock();
    block_on(async {
        let f = Fixture::new();
        let head = f.commit("src/cache.rs", "fn key(tenant: u32) {}\n");
        let intent = PushReceipt {
            authority: PushAuthority::Automatic,
            item_id: ITEM.into(),
            destination: f.dest(),
            commit: head.clone(),
            ..PushReceipt::default()
        };
        f.svc.mutate(SLUG, |ledger, _| {
            ledger.item_mut(ITEM).unwrap().fix_push_receipt = Some(intent);
            true
        });
        let left = push_left_by_a_stop(&f, &head);
        let spec = format!("{head}:refs/heads/{BRANCH}");
        git(
            &f.dir.join("repo"),
            &["push", "-q", f.bare.to_str().unwrap(), &spec],
        );
        let env = Env::default();
        assert_eq!(
            f.publish_handled(&env, true).await,
            PublishOutcome::Opened(7)
        );
        assert_eq!(f.pushes(), 1, "pushed once");
        assert_eq!(f.receipt().authority, PushAuthority::Automatic);
        let pushes = attempts(&f.svc, AttemptAction::Push);
        assert_eq!(pushes.len(), 1, "{pushes:?}");
        assert_eq!(pushes[0].state, AttemptState::Verified);
        let adopted = f.svc.store().attempt_receipts(SLUG, left);
        assert!(
            adopted
                .iter()
                .any(|r| r.adopted && r.effect == ReceiptEffect::Verified),
            "{adopted:?}"
        );
        assert_eq!(launches(&f.svc), 1);
    });
}

/// What the card shows proves a push or a merge only by exact identity:
/// raum's confirmed record of that commit to that branch, the pull request
/// by number merged at exactly that head.
#[test]
fn only_exact_evidence_proves_a_push_or_a_merge() {
    use publication::{merge_seen, push_seen};
    let proved = Observation::Succeeded { cost_micros: None };
    let push = Attempt {
        subject: card_subject(ITEM),
        action: AttemptAction::Push,
        target: publication::push_key(ITEM, &github_dest(), HEAD).target,
        evidence: Evidence {
            commit: Some(HEAD.into()),
            ..Evidence::default()
        },
        ..Attempt::default()
    };
    let pushed = |receipt: PushReceipt| DoppelItem {
        fix_pushed: None,
        fix_push_receipt: Some(receipt),
        ..merge_ready("ci")
    };
    let recorded = receipt_of(PushAuthority::Automatic);
    assert_eq!(push_seen(&pushed(recorded.clone()), &push), proved);
    let unproven = [
        PushReceipt {
            confirmed: false,
            ..recorded.clone()
        },
        PushReceipt {
            commit: "f".repeat(40),
            ..recorded.clone()
        },
        PushReceipt {
            item_id: "bb0002".into(),
            ..recorded.clone()
        },
    ];
    for receipt in unproven {
        let seen = push_seen(&pushed(receipt.clone()), &push);
        assert_eq!(seen, Observation::Unknown, "{receipt:?}");
    }
    let other_branch = Destination {
        branch: "doppel/other".into(),
        ..github_dest()
    };
    let elsewhere = Attempt {
        target: publication::push_key(ITEM, &other_branch, HEAD).target,
        ..push.clone()
    };
    assert_eq!(
        push_seen(&pushed(recorded), &elsewhere),
        Observation::Unknown
    );

    let merge = Attempt {
        subject: card_subject(ITEM),
        action: AttemptAction::Merge,
        target: publication::merge_key(ITEM, 52, HEAD).target,
        evidence: Evidence {
            pr: Some(52),
            commit: Some(HEAD.into()),
            ..Evidence::default()
        },
        ..Attempt::default()
    };
    let pr = |number: u64, state: &str, head: &str| DoppelItem {
        pr: Some(FixPr {
            number,
            state: state.into(),
            head_sha: Some(head.into()),
            ..green_pr()
        }),
        ..merge_ready("ci")
    };
    assert_eq!(merge_seen(&pr(52, "merged", HEAD), &merge), proved);
    assert!(matches!(
        merge_seen(&pr(52, "closed", HEAD), &merge),
        Observation::Failed(_)
    ));
    let other = "f".repeat(40);
    for (number, state, head) in [
        (52, "merged", other.as_str()),
        (52, "open", HEAD),
        (53, "merged", HEAD),
    ] {
        let seen = merge_seen(&pr(number, state, head), &merge);
        assert_eq!(seen, Observation::Unknown, "#{number} {state} at {head}");
    }
}

/// After a restart a push or a merge that was launched is settled from the
/// card by exact identity (`runtime::recover_in`): the confirmed push is
/// adopted; the merge whose pull request is still open stays uncertain
/// until the card shows it merged at exactly its head.
#[test]
fn a_restart_settles_a_push_or_a_merge_from_exact_evidence_only() {
    use crate::commands::doppel::runtime::recover_in;
    let dir = tempfile::tempdir().unwrap();
    let store = raum_core::doppel::DoppelStore::new(dir.path());
    let repository = Repository {
        root: "/repo".into(),
        remote: None,
    };
    let launched = |key: AttemptKey, evidence: Evidence| {
        let request = ReserveRequest {
            repository: repository.clone(),
            key,
            source: own_source(SourceKind::Other, &card_subject(ITEM), false),
            explicit_retry: false,
        };
        let attempt = match store.reserve_attempt(SLUG, &request, 1).unwrap() {
            Reservation::New(attempt) => attempt,
            other => panic!("not reserved: {other:?}"),
        };
        let began = store.begin_attempt(SLUG, attempt.id, &evidence, 2).unwrap();
        assert!(matches!(began, Launch::Go(_)), "{began:?}");
        attempt.id
    };
    let push = launched(
        publication::push_key(ITEM, &github_dest(), HEAD),
        Evidence {
            commit: Some(HEAD.into()),
            ..Evidence::default()
        },
    );
    let merge = launched(
        publication::merge_key(ITEM, 52, HEAD),
        Evidence {
            pr: Some(52),
            commit: Some(HEAD.into()),
            ..Evidence::default()
        },
    );
    let state = |id: i64| store.attempt(SLUG, id).unwrap().state;
    // The card: raum's confirmed push of exactly that commit, its pull
    // request still open.
    let open = one(merge_ready("ci"));
    let recovered = recover_in(
        &store,
        10,
        |_: &str| Some(repository.clone()),
        |_: &str| open.clone(),
        |_: &str| SessionSeen::Gone,
    );
    assert_eq!(recovered.len(), 2);
    assert_eq!(state(push), AttemptState::Verified);
    assert_eq!(state(merge), AttemptState::Uncertain);
    // Still open at the next look: it stays as it is.
    assert_eq!(publication::reconcile_merges(&store, SLUG, &open, 20), 0);
    let merged = one(DoppelItem {
        pr: Some(FixPr {
            state: "merged".into(),
            ..green_pr()
        }),
        ..merge_ready("ci")
    });
    assert_eq!(publication::reconcile_merges(&store, SLUG, &merged, 30), 1);
    assert_eq!(state(merge), AttemptState::Verified);
    assert_eq!(publication::merges_launched_since(&store, SLUG, 0), 1);
}

/// One beat's merge through `github`, as [`Merging::merge`] for any GitHub.
async fn beat(m: &Merging, github: &impl MergeEnv) {
    let cfg = config_for_project(&m.config.lock().unwrap(), SLUG);
    m.svc
        .merge_own_fix_with(github, &m.config, SLUG, &m.root, &cfg)
        .await;
}

/// GitHub that takes the merge and does not confirm it.
#[derive(Default)]
struct Unconfirmed {
    sent: Mutex<usize>,
}

impl MergeEnv for Unconfirmed {
    fn merge_fix(
        &self,
        _root: &Path,
        _target: &MergeTarget,
        allowed: impl Fn() -> bool + Send + Sync,
    ) -> impl Future<Output = Result<DependabotMergeOutcome, String>> + Send {
        let sent = allowed() && allowed();
        if sent {
            *self.sent.lock().unwrap() += 1;
        }
        async move {
            if sent {
                Err("GitHub did not confirm the merge".to_string())
            } else {
                Ok(DependabotMergeOutcome::Waiting)
            }
        }
    }
}

/// GitHub that takes the merge and never answers: raum stops meanwhile.
struct HangMerge;

impl MergeEnv for HangMerge {
    fn merge_fix(
        &self,
        _root: &Path,
        _target: &MergeTarget,
        allowed: impl Fn() -> bool + Send + Sync,
    ) -> impl Future<Output = Result<DependabotMergeOutcome, String>> + Send {
        assert!(allowed() && allowed(), "the merge is sent");
        std::future::pending()
    }
}

/// A merge is one attempt per card, pull request and head, launched by the
/// final check and verified by GitHub's confirmation; one the final check
/// held is cancelled, launched or not, and counts toward nothing.
#[test]
fn a_merge_is_one_attempt_launched_by_the_final_check() {
    let m = Merging::new(merge_ready("ci"));
    let github = FakeGitHub::new(|| {});
    block_on(m.merge(&github));
    assert_eq!(github.sent(), [selected()]);
    let merges = attempts(&m.svc, AttemptAction::Merge);
    assert_eq!(merges.len(), 1, "{merges:?}");
    let merge = &merges[0];
    assert_eq!(merge.key(), publication::merge_key(ITEM, 52, HEAD));
    assert_eq!(merge.state, AttemptState::Verified);
    assert_eq!(merge.launched_by, Some(DecisionMode::Automatic));
    assert_eq!(merge.evidence.pr, Some(52));
    assert_eq!(merge.evidence.commit.as_deref(), Some(HEAD));
    assert_eq!(
        effects(&m.svc, merge.id),
        [ReceiptEffect::Launched, ReceiptEffect::Verified]
    );
    assert_eq!(
        publication::merges_launched_since(m.svc.store(), SLUG, 0),
        1
    );

    // Held between the selection and the call: nothing sent, the launched
    // attempt cancelled.
    let m = Merging::new(merge_ready("ci"));
    let meanwhile = m.meanwhile();
    let github = FakeGitHub::new(move || meanwhile.ledger(|l| l.paused = true));
    block_on(m.merge(&github));
    assert!(github.sent().is_empty());
    let merges = attempts(&m.svc, AttemptAction::Merge);
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_eq!(merges[0].state, AttemptState::Cancelled);
    assert_eq!(
        effects(&m.svc, merges[0].id),
        [ReceiptEffect::Launched, ReceiptEffect::Cancelled]
    );
    assert_eq!(
        publication::merges_launched_since(m.svc.store(), SLUG, 0),
        0
    );
}

/// A merge GitHub did not confirm stays uncertain: no beat sends it again,
/// it counts toward the day's cap, and only the card settles it: merged at
/// exactly its head, adopted; closed, failed.
#[test]
fn a_merge_github_did_not_confirm_is_not_sent_again() {
    for closed in [false, true] {
        let m = Merging::new(merge_ready("ci"));
        let github = Unconfirmed::default();
        block_on(beat(&m, &github));
        block_on(beat(&m, &github));
        assert_eq!(*github.sent.lock().unwrap(), 1, "sent once");
        let id = attempts(&m.svc, AttemptAction::Merge)[0].id;
        let state = || m.svc.store().attempt(SLUG, id).unwrap().state;
        assert_eq!(state(), AttemptState::Uncertain);
        let counted = || publication::merges_launched_since(m.svc.store(), SLUG, 0);
        assert_eq!(counted(), 1);
        // The poll sees the pull request again.
        let polled = if closed { "closed" } else { "merged" };
        m.meanwhile()
            .card(|i| i.pr.as_mut().unwrap().state = polled.to_string());
        block_on(beat(&m, &github));
        assert_eq!(*github.sent.lock().unwrap(), 1);
        if closed {
            assert_eq!(state(), AttemptState::Failed);
            assert_eq!(counted(), 0);
        } else {
            assert_eq!(state(), AttemptState::Verified);
            assert_eq!(counted(), 1);
            let receipts = m.svc.store().attempt_receipts(SLUG, id);
            assert!(receipts.iter().any(|r| r.adopted), "{receipts:?}");
        }
        assert_eq!(attempts(&m.svc, AttemptAction::Merge).len(), 1);
    }
}

/// raum stops while GitHub merges: the merge is uncertain, and the next
/// beat sends nothing.
#[test]
fn a_merge_raum_stopped_during_is_not_sent_again() {
    let m = Merging::new(merge_ready("ci"));
    block_on(cut_off(beat(&m, &HangMerge)));
    let merges = attempts(&m.svc, AttemptAction::Merge);
    assert_eq!(merges.len(), 1, "{merges:?}");
    assert_eq!(merges[0].state, AttemptState::Uncertain);
    let github = FakeGitHub::new(|| {});
    block_on(m.merge(&github));
    assert!(github.asked().is_empty(), "{:?}", github.asked());
    assert_eq!(
        attempts(&m.svc, AttemptAction::Merge)[0].state,
        AttemptState::Uncertain
    );
}

/// Merges launched today whose result is unknown count toward the day's
/// cap, though the ledger never saw them merged.
#[test]
fn merges_whose_result_is_unknown_count_toward_the_days_cap() {
    let m = Merging::new(merge_ready("ci"));
    let repository = crate::commands::doppel::delegation::repository_of(&m.root);
    for n in 0..OWN_MERGES_PER_DAY {
        let item = format!("cc{n:04}");
        let claimed = publication::claim_merge(
            m.svc.store(),
            SLUG,
            repository.clone(),
            &item,
            60 + n as u64,
            HEAD,
            now_ms(),
        );
        let mut claim = match claimed {
            Publication::Start(claim) => *claim,
            other => panic!("not claimed: {other:?}"),
        };
        assert!(publication::launch(
            &mut claim,
            &repository,
            &Evidence::default(),
            now_ms()
        ));
        // raum stops while GitHub merges it.
        drop(claim);
    }
    assert_eq!(m.svc.ledger(SLUG).fixes_merged_since(0), 0);
    let github = FakeGitHub::new(|| {});
    block_on(m.merge(&github));
    assert!(github.asked().is_empty(), "{:?}", github.asked());
    assert!(attempts(&m.svc, AttemptAction::Merge).is_empty());
}
