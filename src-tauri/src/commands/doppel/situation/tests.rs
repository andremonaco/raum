//! The inventory pass (plan 30, P3.4).

use std::fs;
use std::process::Command as StdCommand;
use std::time::{Duration, UNIX_EPOCH};

use raum_core::doppel::situation::{Inventory, ObservedDeployment, ObservedRelease, Situation};

use super::*;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// 4 Dec 2026, 12:00 UTC.
const NOW: u64 = 1_796_385_600_000;

fn report(at_ms: u64) -> InventoryReport {
    InventoryReport {
        at_ms,
        releases: Ok(vec![ObservedRelease {
            tag: "v1.2.0".into(),
            published_ms: at_ms - DAY_MS,
            draft: false,
            prerelease: false,
        }]),
        deployments: Ok(vec![ObservedDeployment {
            environment: "production".into(),
            state: "success".into(),
            at_ms: at_ms - DAY_MS,
        }]),
        authors: Ok(OutsideAuthors {
            people: 3,
            since_ms: at_ms - 90 * DAY_MS,
            newest_ms: at_ms - 2 * DAY_MS,
            newest_number: 41,
        }),
        commits: Ok(vec![OwnCommit {
            hash: "a1".into(),
            at_ms: at_ms - 2 * DAY_MS,
            subject: "Add the importer".into(),
        }]),
        newest_session_ms: Ok(at_ms - 3 * DAY_MS),
    }
}

#[test]
fn an_inventory_that_was_read_updates_the_situation() {
    let mut s = Situation::default();
    assert!(report(NOW).apply(&mut s));
    let inv = &s.inventory;
    assert_eq!(inv.at_ms, NOW);
    assert_eq!(
        (
            inv.releases_read_ms,
            inv.deployments_read_ms,
            inv.authors_read_ms,
            inv.git_read_ms,
            inv.sessions_read_ms
        ),
        (NOW, NOW, NOW, NOW, NOW)
    );
    assert_eq!(inv.newest_commit_ms, NOW - 2 * DAY_MS);
    assert_eq!(inv.newest_session_ms, NOW - 3 * DAY_MS);
    assert_eq!(inv.outside.map(|o| o.people), Some(3));
    assert!(inv.blind.is_empty());
    // Releases and deployments went through the situation's own rules.
    assert!(s.commitment("release").is_some());
    assert!(s.operated(NOW));
    // The same read again changes nothing.
    let mut again = s.clone();
    assert!(!report(NOW).apply(&mut again));
    assert_eq!(again, s);
}

#[test]
fn inventory_failure_is_blind_not_cleared() {
    let mut s = Situation::default();
    report(NOW).apply(&mut s);
    let read = s.clone();
    let later = NOW + 7 * 60 * 60 * 1000;
    let failed = InventoryReport {
        at_ms: later,
        releases: Err("HTTP 403".into()),
        deployments: Err("HTTP 403".into()),
        authors: Err("rate-limited".into()),
        commits: Err("not a git repository".into()),
        newest_session_ms: Err("the agent sessions could not be listed".into()),
    };
    assert!(failed.apply(&mut s));
    let inv = &s.inventory;
    assert_eq!(inv.at_ms, later);
    // Old values stay: what could not be read is not "none".
    assert_eq!(
        Inventory {
            at_ms: read.inventory.at_ms,
            blind: read.inventory.blind.clone(),
            ..inv.clone()
        },
        read.inventory
    );
    assert_eq!(s.commitments, read.commitments);
    assert!(s.operated(NOW));
    let blind: Vec<(&str, &str)> = inv
        .blind
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        blind,
        [
            ("authors", "rate-limited"),
            ("deployments", "HTTP 403"),
            ("git", "not a git repository"),
            ("releases", "HTTP 403"),
            ("sessions", "the agent sessions could not be listed"),
        ]
    );
    // Read again: the reasons go.
    report(later + DAY_MS).apply(&mut s);
    assert!(s.inventory.blind.is_empty());
}

#[test]
fn an_empty_read_is_not_absence() {
    let mut s = Situation::default();
    report(NOW).apply(&mut s);
    let empty = InventoryReport {
        at_ms: NOW + DAY_MS,
        releases: Ok(Vec::new()),
        deployments: Ok(Vec::new()),
        authors: Ok(OutsideAuthors::default()),
        commits: Ok(Vec::new()),
        newest_session_ms: Ok(0),
    };
    empty.apply(&mut s);
    // No release or deployment listed removes nothing; the newest work
    // seen stays the newest.
    assert!(s.commitment("release").is_some());
    assert!(s.operated(NOW + DAY_MS));
    assert_eq!(s.inventory.newest_commit_ms, NOW - 2 * DAY_MS);
    assert_eq!(s.inventory.newest_session_ms, NOW - 3 * DAY_MS);
    assert_eq!(s.inventory.git_read_ms, NOW + DAY_MS);
}

#[test]
fn work_from_a_clock_ahead_counts_as_now() {
    let mut s = Situation::default();
    let mut ahead = report(NOW);
    ahead.newest_session_ms = Ok(NOW + 30 * DAY_MS);
    ahead.apply(&mut s);
    assert_eq!(s.inventory.newest_session_ms, NOW);
}

#[test]
fn the_inventory_is_taken_every_six_hours() {
    let mut inv = Inventory::default();
    assert!(inventory_due(&inv, NOW));
    inv.at_ms = NOW;
    assert!(!inventory_due(&inv, NOW + INVENTORY_EVERY_MS - 1));
    assert!(inventory_due(&inv, NOW + INVENTORY_EVERY_MS));
    // Taken by a clock that ran ahead: taken again now.
    assert!(inventory_due(&inv, NOW - DAY_MS));
}

fn encoded(cwd: &str) -> String {
    cwd.replace(['/', '.'], "-")
}

fn transcript(home: &Path, cwd: &str, at_ms: u64) {
    let dir = home.join(".claude").join("projects").join(encoded(cwd));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.jsonl");
    fs::write(&path, "{}").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_millis(at_ms))
        .unwrap();
}

#[test]
fn newest_session_ms_skips_doppel_worktrees() {
    let porcelain = "\
worktree /work/shop
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /work/shop/.raum/feat
HEAD 2222222222222222222222222222222222222222
branch refs/heads/feat/importer

worktree /work/shop/.raum/fix
HEAD 3333333333333333333333333333333333333333
branch refs/heads/doppel/upgrade-lodash-0001-ab12cd

worktree /work/shop/.raum/prefixed
HEAD 4444444444444444444444444444444444444444
branch refs/heads/ada/doppel/x-0001-ab12cd

worktree /work/shop/.raum/detached
HEAD 5555555555555555555555555555555555555555
detached";
    let cwds = session_cwds(Path::new("/work/shop"), porcelain);
    assert_eq!(
        cwds,
        [
            PathBuf::from("/work/shop"),
            PathBuf::from("/work/shop/.raum/feat"),
            PathBuf::from("/work/shop/.raum/detached"),
        ]
    );
    let home = tempfile::tempdir().unwrap();
    transcript(home.path(), "/work/shop", NOW - 5 * DAY_MS);
    transcript(home.path(), "/work/shop/.raum/feat", NOW - 2 * DAY_MS);
    transcript(home.path(), "/work/shop/.raum/fix", NOW - 60_000);
    transcript(home.path(), "/work/shop/.raum/prefixed", NOW - 60_000);
    assert_eq!(
        newest_session_ms(&cwds, home.path()).unwrap(),
        NOW - 2 * DAY_MS
    );
    // Outside a repository: the root alone.
    assert_eq!(
        session_cwds(Path::new("/work/shop"), ""),
        [PathBuf::from("/work/shop")]
    );
}

fn git_ok(dir: &Path, args: &[&str]) {
    let out = StdCommand::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn commit(dir: &Path, subject: &str) {
    fs::write(dir.join("f"), subject).unwrap();
    git_ok(dir, &["add", "f"]);
    git_ok(dir, &["commit", "-q", "-m", subject]);
}

#[tokio::test]
async fn commit_query_excludes_doppel_branches() {
    let repo = tempfile::tempdir().unwrap();
    let dir = repo.path();
    git_ok(dir, &["init", "-q", "-b", "main"]);
    git_ok(dir, &["config", "user.email", "dev.raum@example.com"]);
    git_ok(dir, &["config", "user.name", "Dev"]);
    commit(dir, "Start the importer");
    for (branch, subject) in [
        ("doppel/upgrade-lodash-0001-ab12cd", "Upgrade lodash"),
        ("ada/doppel/fix-ci-0001-cd34ef", "Fix CI"),
        ("custom-fix", "A fix on a branch doppel recorded"),
        ("feat/export", "Add the export"),
    ] {
        git_ok(dir, &["checkout", "-q", "-b", branch]);
        commit(dir, subject);
        git_ok(dir, &["checkout", "-q", "main"]);
    }
    // A remote copy of doppel's branch is doppel's too.
    git_ok(
        dir,
        &[
            "update-ref",
            "refs/remotes/origin/doppel/upgrade-lodash-0001-ab12cd",
            "doppel/upgrade-lodash-0001-ab12cd",
        ],
    );
    commit(dir, "Merge the card's work (doppel:3fa9c1)");
    git_ok(
        dir,
        &[
            "-c",
            "user.email=someone@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "Someone else's commit",
        ],
    );
    // The address is matched as written, not as a pattern (`.` is not any
    // character).
    git_ok(
        dir,
        &[
            "-c",
            "user.email=devXraum@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "Not the same address",
        ],
    );
    commit(dir, "Finish the importer");

    let now = raum_core::usage::time::now_ms().try_into().unwrap();
    let commits = own_commits(dir, &["custom-fix".to_string()], now)
        .await
        .unwrap();
    let mut subjects: Vec<&str> = commits.iter().map(|c| c.subject.as_str()).collect();
    subjects.sort_unstable();
    assert_eq!(
        subjects,
        [
            "Add the export",
            "Finish the importer",
            "Start the importer"
        ]
    );
    assert!(commits.iter().all(|c| c.at_ms > 0 && c.at_ms <= now));

    // No address set: blind, with the reason.
    let bare = tempfile::tempdir().unwrap();
    git_ok(bare.path(), &["init", "-q", "-b", "main"]);
    let no_email = StdCommand::new("git")
        .current_dir(bare.path())
        .args(["config", "user.email"])
        .output()
        .unwrap();
    if no_email.stdout.is_empty() {
        let why = own_commits(bare.path(), &[], now).await.unwrap_err();
        assert!(why.contains("user.email"), "{why}");
    }
    // Not a repository at all.
    let none = tempfile::tempdir().unwrap();
    assert!(own_commits(none.path(), &[], now).await.is_err());
}
