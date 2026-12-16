//! raum's publisher against a real repository, a linked worktree for the
//! fix and a local bare repository as its remote. Nothing leaves the
//! machine: the only remotes are the bare fixtures.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use raum_core::agent::{AgentKind, SessionId};
use raum_core::agent_state::PromptUpdated;
use raum_core::config::{Autonomy, DoppelConfig, Level, Lifecycle, TrackedSession};
use raum_core::doppel::duty::publish as hold;
use raum_core::doppel::ledger::claim_marker;
use raum_core::doppel::publish::{self as rules, Destination};
use raum_core::doppel::{DoppelItem, Duty, DutyFilter, ItemStatus, ThreadRole};
use raum_core::provenance::PromptAuthor;

use super::*;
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

    /// Publish as the app does where the developer let doppel handle the
    /// card's stage (`handled` is what [`unasked`] said).
    async fn publish_handled(&self, env: &Env, handled: bool) -> PublishOutcome {
        publish(
            &self.svc,
            env,
            SLUG,
            &PublishKind::Fix(ITEM.into()),
            handled,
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
            .contains("if handled && rules::asks_first(&changed).is_none() {")
    );
    assert!(answer.contains(&calls[1]));
    assert!(source[answer.start..calls[1]].contains("if !allow {"));
    // `handled` comes from the developer's setup, nowhere else.
    assert_eq!(
        source
            .matches("unasked(&cfg, &svc.ledger(slug), id)")
            .count(),
        1
    );
    assert!(source.contains("        && cfg.pushes_for(item.work_stage())\n"));
    // And the push itself is only in it.
    assert_eq!(source.matches("= push(common, dest, sha)").count(), 1);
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
    use raum_core::doppel::{FactState, FixPr, Ledger, MergedPr};
    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    let mut cfg = DoppelConfig {
        enabled: true,
        ..DoppelConfig::default()
    };
    let pr = || FixPr {
        number: 52,
        url: "https://github.com/acme/app/pull/52".into(),
        state: "open".into(),
        checks: "green".into(),
        head_sha: Some(HEAD.into()),
        additions: Some(12),
        deletions: Some(3),
        files: vec!["src/parser.rs".into()],
        ..FixPr::default()
    };
    let item = |watch: &str| DoppelItem {
        id: ITEM.into(),
        watch: Some(watch.into()),
        dispatched: true,
        fix_pushed: Some(HEAD.into()),
        pr: Some(pr()),
        ..DoppelItem::default()
    };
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
    assert_eq!(mergeable_fixes(&cfg, &ledger(item("ci")), now), [ITEM]);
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
