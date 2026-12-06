//! tidy's runners against real git repositories in a temp folder, and the
//! sync against a service with no app.

use std::path::Path;
use std::process::Command;

use raum_core::doppel::duty::tidy::FindingKind;
use raum_core::doppel::duty::work::ASK_STEP;
use raum_core::doppel::{Actor, DutyState};

use super::*;

const DAY: u64 = 24 * 60 * 60 * 1000;

/// `git` in `dir`, with no hooks, no signing and no global or system
/// settings; `at_ms` dates the commit.
fn git_at(dir: &Path, args: &[&str], at_ms: Option<u64>) -> String {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args);
    if let Some(at) = at_ms {
        let date = format!("@{} +0000", at / 1000);
        cmd.env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_at(dir, args, None)
}

fn commit(dir: &Path, file: &str, text: &str, at_ms: Option<u64>) -> String {
    std::fs::write(dir.join(file), text).unwrap();
    git_at(dir, &["add", file], at_ms);
    git_at(dir, &["commit", "-q", "-m", file], at_ms);
    git(dir, &["rev-parse", "HEAD"])
}

/// A repository on `main` with a merged branch `feat/done`.
fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "me@example.com"]);
    git(root, &["config", "user.name", "Me"]);
    commit(root, "README.md", "hello\n", None);
    git(root, &["branch", "feat/done"]);
    dir
}

#[test]
fn deleting_branches_refuses_one_that_moved_since_its_merge() {
    let dir = repo();
    let root = dir.path();
    let done = git(root, &["rev-parse", "feat/done"]);
    // Squash-merged as #5: its tip is the merged head.
    git(root, &["checkout", "-q", "-b", "feat/squash"]);
    let squash = commit(root, "squash.txt", "s\n", None);
    // Merged as #6, then moved on.
    git(root, &["checkout", "-q", "-b", "feat/moved", "main"]);
    let merged_head = commit(root, "moved.txt", "1\n", None);
    commit(root, "moved.txt", "2\n", None);
    // Never merged, and raum thought it was: git refuses `-d`.
    git(root, &["checkout", "-q", "-b", "feat/open", "main"]);
    let open = commit(root, "open.txt", "o\n", None);
    // Checked out in a worktree.
    git(root, &["checkout", "-q", "main"]);
    git(root, &["branch", "feat/wt"]);
    let wt = git(root, &["rev-parse", "feat/wt"]);
    let wt_dir = tempfile::tempdir().unwrap();
    let wt_path = wt_dir.path().join("wt");
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            wt_path.to_str().unwrap(),
            "feat/wt",
        ],
    );

    let branch = |name: &str, tip: &str, pr: Option<u64>| MergedBranch {
        name: name.into(),
        tip: tip.into(),
        pr,
    };
    let listed = [
        branch("feat/done", &done, None),
        branch("feat/squash", &squash, Some(5)),
        branch("feat/moved", &merged_head, Some(6)),
        branch("feat/open", &open, None),
        branch("feat/wt", &wt, None),
        branch("feat/already-gone", &done, None),
        branch("-D", &done, None),
    ];
    let (deleted, refused) = tauri::async_runtime::block_on(delete_branches(root, &listed));
    assert_eq!(deleted, ["feat/done", "feat/squash"]);
    let refused: Vec<(&str, &str)> = refused
        .iter()
        .map(|(n, w)| (n.as_str(), w.as_str()))
        .collect();
    assert_eq!(
        refused,
        [
            ("feat/moved", "it moved since it was merged"),
            ("feat/open", "git would not delete it"),
            ("feat/wt", "it is checked out"),
            ("-D", "its name is not one raum passes to git"),
        ]
    );
    let left = git(
        root,
        &["for-each-ref", "refs/heads", "--format=%(refname:short)"],
    );
    let left: Vec<&str> = left.lines().collect();
    assert_eq!(left, ["feat/moved", "feat/open", "feat/wt", "main"]);
    assert_eq!(
        deleted_line(
            &deleted,
            &[("feat/moved".into(), "it moved since it was merged".into())]
        ),
        "Deleted 2 branches. Kept feat/moved: it moved since it was merged."
    );
}

#[test]
fn missing_tools_are_listed_as_not_checked() {
    let dir = repo();
    let root = dir.path();
    let now = now_ms();
    // One TODO of the developer's, 60 days old; one written yesterday.
    commit(
        root,
        "old.rs",
        "// TODO: drop the old parser\n",
        Some(now - 60 * DAY),
    );
    commit(root, "new.rs", "// TODO: later\n", Some(now - DAY));
    for (file, text) in [
        ("Cargo.toml", "[package]\nname = \"x\"\n"),
        ("pyproject.toml", "[project]\nname = \"x\"\n"),
        ("go.mod", "module x\n"),
    ] {
        std::fs::write(root.join(file), text).unwrap();
    }
    std::fs::create_dir_all(root.join("frontend")).unwrap();
    std::fs::write(root.join("frontend/package.json"), "{}").unwrap();
    std::fs::write(root.join("frontend/tsconfig.json"), "{}").unwrap();

    let found = tauri::async_runtime::block_on(collect(root, &Tools::default(), &[], now));
    assert_eq!(found.checked, ["git"]);
    assert_eq!(
        found.not_checked,
        [
            "Rust (no cargo-machete)",
            "TypeScript (no tsc in node_modules)",
            "Python (no vulture)",
            "Go (no staticcheck)",
        ]
    );
    assert_eq!(found.findings.len(), 1, "{:?}", found.findings);
    assert_eq!(found.findings[0].kind, FindingKind::Todo);
    assert_eq!(found.findings[0].place(), "old.rs:1");
    // `feat/done` points at an older commit of `main`: merged.
    let names: Vec<&str> = found.branches.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["feat/done"]);
    assert!(found.worktrees.is_empty());

    // A folder that is no git repository: git is not checked either.
    let bare = tempfile::tempdir().unwrap();
    let found = tauri::async_runtime::block_on(collect(bare.path(), &Tools::default(), &[], now));
    assert!(found.checked.is_empty());
    assert_eq!(found.not_checked, ["git (it could not be read)"]);
}

#[test]
fn a_pass_opens_when_due_waits_for_collection_and_is_dropped_when_switched_off() {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    let root = dir.path();
    let slug = "p";
    let now = now_ms();
    // The first beat only notes when doppel first saw the project.
    sync(&svc, slug, root, false, &[], true, now);
    assert!(svc.ledger(slug).work.tidy_first_seen_ms > 0);
    assert!(svc.store().duties(slug, DutyFilter::All).is_empty());

    // Studied, seen eight days ago, worked on yesterday: due.
    svc.mutate(slug, |ledger, _| {
        ledger.understanding.overview.shown_ms = 1;
        ledger.work.tidy_first_seen_ms = now - 8 * DAY;
        ledger.activity.last_turn_ms = now - DAY;
        true
    });
    // A session works: the pass opens but code does not collect yet.
    sync(&svc, slug, root, false, &[], true, now);
    let live = svc.store().duties(slug, DutyFilter::Live);
    assert_eq!(live.len(), 1);
    let pass = &live[0];
    assert_eq!(pass.kind, DutyKind::Tidy);
    assert_eq!(pass.state, DutyState::Waiting);
    assert_eq!(pass.step, STEP_COLLECT);
    assert_eq!(
        pass.due_ms, None,
        "its date is in the detail, not the due rung"
    );
    assert_eq!(svc.ledger(slug).work.tidy_last_ms, now - DAY);
    assert!(COLLECTING.lock().unwrap().is_empty());
    // The next beat does not open another.
    sync(&svc, slug, root, false, &[], true, now);
    assert_eq!(svc.store().duties(slug, DutyFilter::All).len(), 1);

    // What code found is taken; a finding kept before is left out.
    let keep = Finding::new(
        FindingKind::UnusedCode,
        "tsc",
        "a.ts",
        1,
        "kept",
        "`kept` is unused",
    );
    let judge = Finding::new(
        FindingKind::UnusedCode,
        "tsc",
        "a.ts",
        9,
        "dead",
        "`dead` is unused",
    );
    svc.mutate(slug, |ledger, now| {
        tidy::remember_kept(
            &mut ledger.work.tidy_kept,
            std::slice::from_ref(&keep.id),
            now,
        )
    });
    let found = Collected {
        findings: vec![keep, judge.clone()],
        checked: vec!["tsc".into()],
        ..Collected::default()
    };
    assert!(take_collected(&svc, slug, &pass.id, found, now).is_none());
    let pass = svc.store().duties(slug, DutyFilter::Live).remove(0);
    assert_eq!(
        (pass.state, pass.next_actor),
        (DutyState::Open, Actor::Doppel)
    );
    assert_eq!(pass.step, ASK_STEP);
    let ids: Vec<String> = TidyDetail::of(&pass)
        .findings
        .into_iter()
        .map(|f| f.id)
        .collect();
    assert_eq!(ids, std::slice::from_ref(&judge.id));
    // A second collection for the same pass is not taken.
    assert!(take_collected(&svc, slug, &pass.id, Collected::default(), now).is_none());

    // The judge said to keep it: remembered.
    let mut judged = pass.clone();
    judged.detail = serde_json::json!({
        "verdicts": [{ "id": judge.id, "verdict": "keep", "reason": "used by a macro" }],
    });
    after_answer(&svc, slug, &judged);
    assert!(svc.ledger(slug).work.tidy_kept.contains_key(&judge.id));

    // Switched off: the pass is no longer owed.
    sync(&svc, slug, root, true, &[], false, now);
    let all = svc.store().duties(slug, DutyFilter::All);
    assert_eq!(all[0].state, DutyState::Dropped);
    assert!(svc.store().duties(slug, DutyFilter::Live).is_empty());
}
