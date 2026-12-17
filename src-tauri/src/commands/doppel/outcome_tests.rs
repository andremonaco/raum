//! The app's side of delegated outcomes: the release process read from a
//! checkout, an order taken on once, the project's sessions, a prepared
//! worktree read by git alone, and the owner's controls on the store.

use std::process::Command;

use raum_core::agent::AgentKind;
use raum_core::doppel::Origin;
use raum_core::doppel::outcome::MessageAuthor;
use serde_json::json;

use super::*;

const WORKFLOW: &str = include_str!("../../../../.github/workflows/propose-release.yml");
/// Thursday 17 Dec 2026, 10:00 UTC.
const NOW: u64 = 1_797_501_600_000;

fn checkout(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let full = dir.path().join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, text).unwrap();
    }
    dir
}

fn raum_checkout() -> tempfile::TempDir {
    checkout(&[(".github/workflows/propose-release.yml", WORKFLOW)])
}

fn terms(version: &str) -> DelegationTerms {
    DelegationTerms {
        project_slug: "raum".into(),
        project_name: "raum".into(),
        version: version.into(),
        due: None,
        said: format!("Get raum {version} ready for release"),
    }
}

fn source(seq: u64) -> OutcomeSource {
    OutcomeSource {
        message_seq: Some(seq),
        origin: Origin::DeveloperTyped,
        author: MessageAuthor::Typed,
        said: "Get raum ready for release".into(),
        at_ms: NOW,
    }
}

#[test]
fn the_release_process_is_read_from_the_checkouts_workflows() {
    let dir = checkout(&[
        (".github/workflows/ci.yml", "name: CI\non: push\n"),
        (".github/workflows/propose-release.yml", WORKFLOW),
    ]);
    let p = read_process(dir.path()).unwrap();
    assert_eq!(p.source, ".github/workflows/propose-release.yml");
    assert_eq!(p.base, "main");
    assert_eq!(p.branch_prefix, "release/v");
    assert_eq!(p.manifest, "src-tauri/Cargo.toml");
    assert_eq!(p.lockfile.as_deref(), Some("Cargo.lock"));
    assert_eq!(p.lock_package.as_deref(), Some("raum"));
    assert_eq!(p.changelog.as_deref(), Some("src-tauri/CHANGELOG.md"));

    // No workflows, one that is no workflow file, or one too large: none.
    assert!(read_process(checkout(&[("README.md", "raum\n")]).path()).is_none());
    let txt = checkout(&[(".github/workflows/propose-release.txt", WORKFLOW)]);
    assert!(read_process(txt.path()).is_none());
    let big = format!("{WORKFLOW}{}", "#\n".repeat(140_000));
    let large = checkout(&[(".github/workflows/propose-release.yml", big.as_str())]);
    assert!(read_process(large.path()).is_none());
}

#[test]
fn the_locked_package_is_the_manifests_own_where_the_workflow_names_none() {
    let workflow = "jobs:\n  propose:\n    steps:\n      - run: |\n          \
        git checkout -b \"release-v${VERSION}\"\n          \
        git add Cargo.toml Cargo.lock CHANGELOG.md\n          \
        gh pr create --base trunk --title \"chore: release v${VERSION}\"\n";
    let dir = checkout(&[
        (".github/workflows/release.yaml", workflow),
        (
            "Cargo.toml",
            "[package]\nname = \"widget\"\nversion = \"1.2.3\"\n",
        ),
    ]);
    let p = read_process(dir.path()).unwrap();
    assert_eq!(
        (p.base.as_str(), p.branch_prefix.as_str()),
        ("trunk", "release-v")
    );
    assert_eq!(p.manifest, "Cargo.toml");
    assert_eq!(p.lock_package.as_deref(), Some("widget"));
}

#[test]
fn an_order_is_taken_on_once_with_a_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let root = raum_checkout();
    let first = accept_in(
        &store,
        "raum",
        Some(root.path()),
        terms("0.3.0"),
        source(7),
        NOW,
    )
    .unwrap();
    assert!(
        first
            .text
            .starts_with("I'll get raum 0.3.0 ready for release."),
        "{}",
        first.text
    );
    assert!(
        first.text.contains("the release pull request into `main`"),
        "{}",
        first.text
    );
    assert!(first.text.ends_with(rules::STOP_LINE), "{}", first.text);
    let id = first.opened.clone().unwrap();
    let o = store.outcome("raum", &id).unwrap();
    assert!(o.terms.process.is_some());
    assert_eq!(o.state, OutcomeState::Accepted);

    // The same message again, or the same result asked for again: nothing new.
    for again in [source(7), source(8)] {
        let reply = accept_in(
            &store,
            "raum",
            Some(root.path()),
            terms("0.3.0"),
            again,
            NOW + 1,
        )
        .unwrap();
        assert_eq!(reply.opened, None);
        assert!(
            reply
                .text
                .starts_with("I'm on this already: raum 0.3.0 ready for release."),
            "{}",
            reply.text
        );
    }
    assert_eq!(store.outcomes("raum", OutcomeFilter::Live).len(), 1);

    // Without a known process the receipt says what it needs first.
    let unknown = accept_in(&store, "raum", None, terms("0.4.0"), source(9), NOW).unwrap();
    assert!(unknown.opened.is_some());
    assert!(
        unknown
            .text
            .contains("I don't know yet how raum proposes a release"),
        "{}",
        unknown.text
    );

    // At most three at once.
    let third = accept_in(
        &store,
        "raum",
        Some(root.path()),
        terms("0.5.0"),
        source(10),
        NOW,
    );
    assert!(third.unwrap().opened.is_some());
    let refused = accept_in(
        &store,
        "raum",
        Some(root.path()),
        terms("0.6.0"),
        source(11),
        NOW,
    )
    .unwrap();
    assert_eq!(refused.opened, None);
    assert!(
        refused
            .text
            .starts_with("I can't take this on: three results are open"),
        "{}",
        refused.text
    );

    // Terms for another project, or without a version, are not written.
    assert!(
        accept_in(
            &store,
            "shop",
            Some(root.path()),
            terms("0.7.0"),
            source(12),
            NOW
        )
        .is_err()
    );
    let mut vague = terms("0.7.0");
    vague.version = "soon".into();
    assert!(accept_in(&store, "raum", Some(root.path()), vague, source(13), NOW).is_err());
    assert_eq!(store.outcomes("raum", OutcomeFilter::All).len(), 3);
}

fn session(id: &str, slug: &str, kind: &str, state: Option<&str>) -> TrackedSession {
    serde_json::from_value(json!({
        "session_id": id,
        "project_slug": slug,
        "kind": kind,
        "created_at_unix_ms": 1,
        "last_state": state,
    }))
    .unwrap()
}

#[test]
fn the_projects_sessions_say_who_works_and_which_correction_is_done() {
    let sessions = vec![
        session("raum-codex-1", "raum", "codex", Some("working")),
        session("raum-codex-2", "raum", "codex", Some("completed")),
        session("raum-codex-4", "raum", "codex", Some("idle")),
        session("raum-shell-1", "raum", "shell", Some("working")),
        session("raum-claude-9", "shop", "claude-code", Some("working")),
    ];
    let own: Vec<String> = [
        "raum-codex-1",
        "raum-codex-2",
        "raum-codex-3",
        "raum-codex-4",
    ]
    .map(String::from)
    .to_vec();
    let facts = facts_of(&sessions, "raum", &own, |_| None);
    // Only doppel's own work in raum: a shell and another project's agent
    // do not count.
    assert!(!facts.agent_working);
    // Finished, or gone; an idle one is not done.
    let done: BTreeSet<String> = ["raum-codex-2", "raum-codex-3"].map(String::from).into();
    assert_eq!(facts.done, done);

    // Another agent at work in the project counts, and what the live
    // state says wins over the one last written.
    let mut more = sessions.clone();
    more.push(session(
        "raum-claude-1",
        "raum",
        "claude-code",
        Some("idle"),
    ));
    let live = |id: &str| match id {
        "raum-claude-1" | "raum-codex-1" => Some(AgentState::Working),
        "raum-codex-4" => Some(AgentState::Errored),
        _ => None,
    };
    let facts = facts_of(&more, "raum", &own, live);
    assert!(facts.agent_working);
    assert!(facts.done.contains("raum-codex-4"));
    assert!(!facts.done.contains("raum-codex-1"));
}

fn has_git() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=raum-test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write_release(dir: &Path, version: &str) {
    let files = [
        (
            "Cargo.toml",
            format!("[package]\nname = \"raum\"\nversion = \"{version}\"\n"),
        ),
        (
            "Cargo.lock",
            format!("version = 4\n\n[[package]]\nname = \"raum\"\nversion = \"{version}\"\n"),
        ),
        (
            "CHANGELOG.md",
            format!("# Changelog\n\n## [Unreleased]\n\n## [{version}] - 2026-12-17\n"),
        ),
    ];
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
}

fn plain_process() -> ReleaseProcess {
    ReleaseProcess {
        source: ".github/workflows/propose-release.yml".into(),
        base: "main".into(),
        branch_prefix: "release/v".into(),
        title_prefix: "chore(release): v".into(),
        manifest: "Cargo.toml".into(),
        lockfile: Some("Cargo.lock".into()),
        lock_package: Some("raum".into()),
        changelog: Some("CHANGELOG.md".into()),
    }
}

#[test]
fn a_prepared_worktree_is_read_by_git_alone() {
    if !has_git() {
        eprintln!("skipping: no git available");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "-q"]);
    write_release(repo, "0.2.2");
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "chore(release): v0.2.2"]);
    let bot = git(repo, &["rev-parse", "HEAD"]);
    let branch = "doppel/release-0.3.0-abc1234-o0123456789";
    git(repo, &["checkout", "-q", "-b", branch]);
    let p = PreparedCorrection {
        key: "prepare@0.3.0@abc1234".into(),
        version: "0.3.0".into(),
        candidate: 41,
        against_head: bot.clone(),
        branch: branch.into(),
        state: PreparedState::Running,
        ..PreparedCorrection::default()
    };
    let process = plain_process();
    let wt = repo.to_string_lossy().into_owned();
    let seen = |done: bool| match read_prepared(&wt, &p, &process, done) {
        Some(Read::Seen(read)) => read,
        other => panic!("{other:?}"),
    };

    // Nothing committed yet.
    let read = seen(false);
    assert_eq!(read.head, bot);
    assert!(read.changed.is_empty() && !read.dirty && read.starts_from_candidate);

    // The session's commit: the three files say 0.3.0, and code finds it right.
    write_release(repo, "0.3.0");
    git(repo, &["commit", "-q", "-am", "chore(release): v0.3.0"]);
    let read = seen(true);
    assert_ne!(read.head, bot);
    assert_eq!(read.changed, ["CHANGELOG.md", "Cargo.lock", "Cargo.toml"]);
    assert_eq!(
        (
            read.manifest.as_deref(),
            read.lock.as_deref(),
            read.changelog.top()
        ),
        (Some("0.3.0"), Some("0.3.0"), Some("0.3.0"))
    );
    assert!(read.starts_from_candidate && !read.dirty && read.session_done);
    assert!(rules::validate("0.3.0", Some(&process), &p, &read).is_empty());

    // A change left uncommitted shows; the versions are read at the commit.
    std::fs::write(
        repo.join("Cargo.toml"),
        "[package]\nname = \"raum\"\nversion = \"9.9.9\"\n",
    )
    .unwrap();
    let read = seen(true);
    assert!(read.dirty);
    assert_eq!(read.manifest.as_deref(), Some("0.3.0"));
    assert!(!rules::validate("0.3.0", Some(&process), &p, &read).is_empty());
    git(repo, &["checkout", "-q", "--", "Cargo.toml"]);

    // On another branch, or gone: it cannot be read as this preparation.
    git(repo, &["checkout", "-q", "-b", "release/v0.3.0"]);
    assert_eq!(
        read_prepared(&wt, &p, &process, true),
        Some(Read::Blind("its worktree is not on its own branch".into()))
    );
    let gone = repo.join("gone").to_string_lossy().into_owned();
    assert_eq!(
        read_prepared(&gone, &p, &process, true),
        Some(Read::Blind("its worktree is gone".into()))
    );
}

#[test]
fn the_owners_controls_change_the_record() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let root = raum_checkout();
    let id = accept_in(
        &store,
        "raum",
        Some(root.path()),
        terms("0.3.0"),
        source(7),
        NOW,
    )
    .unwrap()
    .opened
    .unwrap();

    assert!(
        control_in(&store, "raum", &id, 0, &Control::Cancel, NOW, 60)
            .unwrap_err()
            .contains("terms changed")
    );
    assert_eq!(store.outcome("raum", &id).unwrap().revision, 1);
    let (o, done) = control_in(&store, "raum", &id, 1, &Control::Pause, NOW + 1, 60).unwrap();
    assert_eq!(o.state, OutcomeState::Paused);
    assert!(!done.reconcile);
    assert!(
        done.receipt
            .unwrap()
            .starts_with("Paused raum 0.3.0 ready for release.")
    );
    assert_eq!(
        store.outcome("raum", &id).unwrap().state,
        OutcomeState::Paused
    );
    assert_eq!(
        control_in(&store, "raum", &id, 1, &Control::Pause, NOW + 2, 60).unwrap_err(),
        "it is paused already"
    );
    let resume = Control::from_action("resume").unwrap();
    let (o, done) = control_in(&store, "raum", &id, 1, &resume, NOW + 3, 60).unwrap();
    assert_eq!(o.state, OutcomeState::Accepted);
    assert!(done.reconcile);

    let (o, _) = control_in(&store, "raum", &id, 1, &Control::Cancel, NOW + 4, 60).unwrap();
    assert_eq!(o.state, OutcomeState::Cancelled);
    assert_eq!(
        control_in(&store, "raum", &id, 1, &resume, NOW + 5, 60).unwrap_err(),
        "it has ended"
    );
    assert_eq!(
        control_in(&store, "raum", "o0000000000", 1, &resume, NOW, 60).unwrap_err(),
        "there is no such result"
    );
    // Ended, its result is free to be asked for again.
    let again = accept_in(
        &store,
        "raum",
        Some(root.path()),
        terms("0.3.0"),
        source(8),
        NOW + 6,
    );
    assert!(again.unwrap().opened.is_some());
}

#[test]
fn only_an_outcomes_step_is_its_own() {
    assert!(owns(&rules::step_id("o0123456789")));
    assert!(!owns("d0123456789"));
    assert!(!owns("outcome:o0123456789"));
    let mut ledger = Ledger::default();
    assert!(!fix_in_flight(&ledger));
    ledger.items.push(raum_core::doppel::DoppelItem {
        dispatched: true,
        status: ItemStatus::Claimed,
        ..raum_core::doppel::DoppelItem::default()
    });
    assert!(fix_in_flight(&ledger));
}

#[test]
fn recovery_adopts_only_the_matching_launch_and_never_promotes_it_to_ready() {
    let mut o = Outcome {
        prepared: Some(PreparedCorrection {
            attempt_id: Some(7),
            key: "key".into(),
            candidate: 12,
            version: "0.3.0".into(),
            state: PreparedState::Starting,
            against_head: "abc".into(),
            branch: "doppel/draft".into(),
            harness: Some(AgentKind::Codex),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut attempt = Attempt {
        id: 7,
        subject: "release:12:0.3.0".into(),
        action: AttemptAction::Fix,
        target: "abc".into(),
        state: AttemptState::Uncertain,
        evidence: Evidence {
            session: Some("worker".into()),
            external: Some("/draft".into()),
            branch: Some("doppel/draft".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(!apply_launch(&mut o, &attempt, NOW));
    attempt.state = AttemptState::Verified;
    attempt.id = 8;
    assert!(!apply_launch(&mut o, &attempt, NOW));
    attempt.id = 7;
    attempt.target = "other".into();
    assert!(!apply_launch(&mut o, &attempt, NOW));
    attempt.target = "abc".into();
    // A changed deadline keeps the same draft. Follow its existing session.
    o.revision += 1;
    assert!(apply_launch(&mut o, &attempt, NOW));
    assert!(!apply_launch(&mut o, &attempt, NOW));
    let p = o.prepared.unwrap();
    assert_eq!(p.state, PreparedState::Running);
    assert_eq!(p.session.as_deref(), Some("worker"));
    assert_eq!(p.worktree.as_deref(), Some("/draft"));
    assert!(o.verified.is_none());
}
