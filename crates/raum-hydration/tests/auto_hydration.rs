//! End to end: a project with no hydration settings at all gets worktrees that
//! have everything git does not check out.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

use raum_core::config::{HydrationManifest, NESTED_PATH_PATTERN, WorktreeConfig};
use raum_hydration::{CreateParams, create_worktree};

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .expect("git on PATH");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn params(branch: &str) -> CreateParams {
    CreateParams {
        branch: branch.into(),
        create_branch: true,
        from_ref: None,
        base_branch: None,
        skip_hydration: false,
        username: "tester".into(),
    }
}

#[test]
fn a_project_without_settings_gets_runnable_worktrees() {
    let outside = tempfile::tempdir().unwrap();
    let repo = outside.path().join("proj");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    write(
        &repo.join(".gitignore"),
        "node_modules/\n.env\ntarget/\n.outside-link\n",
    );
    write(&repo.join("src/main.rs"), "fn main() {}");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    // What a developer has after `npm install`, a build and local setup.
    write(&repo.join(".env"), "API_KEY=local");
    write(
        &repo.join("node_modules/dep/index.js"),
        "module.exports = 1",
    );
    write(&repo.join("target/debug/app"), "binary");

    // Worktrees nested in the project (`<root>/.raum/<branch>`), raum's default.
    let worktree = WorktreeConfig {
        path_pattern: NESTED_PATH_PATTERN.into(),
        ..WorktreeConfig::default()
    };
    let manifest = HydrationManifest::default();

    let first = create_worktree(
        "proj",
        &repo,
        &worktree,
        &manifest,
        &params("one"),
        &mut |_| {},
    )
    .expect("first worktree");
    assert_eq!(first.not_cloned, 0);
    assert_eq!(
        std::fs::read_to_string(first.path.join(".env")).unwrap(),
        "API_KEY=local"
    );
    assert_eq!(
        std::fs::read_to_string(first.path.join("node_modules/dep/index.js")).unwrap(),
        "module.exports = 1"
    );
    assert!(first.path.join("target/debug/app").is_file());
    // A copy, not a link: the worktree cannot change the project root's files.
    assert!(
        !first
            .path
            .join("node_modules")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    std::fs::write(first.path.join(".env"), "API_KEY=changed").unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.join(".env")).unwrap(),
        "API_KEY=local"
    );

    let external = outside.path().join("external.txt");
    write(&external, "outside the project");
    symlink(&external, repo.join(".outside-link")).unwrap();
    let hook = outside.path().join("post-create");
    write(&hook, "#!/bin/sh\nprintf ran > setup-marker\n");
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut worktree = worktree;
    worktree.hooks.post_create = Some(hook.to_string_lossy().into_owned());

    // A second worktree must not receive a copy of the first one, which also
    // sits in a gitignored folder of the project root.
    let second = create_worktree(
        "proj",
        &repo,
        &worktree,
        &manifest,
        &params("two"),
        &mut |_| {},
    )
    .expect("second worktree");
    assert!(second.path.join("node_modules/dep/index.js").is_file());
    assert!(!second.path.join(".raum").exists());
    assert_eq!(second.not_cloned, 1);
    assert!(!second.path.join(".outside-link").exists());
    assert_eq!(
        std::fs::read_to_string(second.path.join("setup-marker")).unwrap(),
        "ran"
    );
}

#[test]
fn a_hydration_failure_reports_the_worktree_it_left_behind() {
    let outside = tempfile::tempdir().unwrap();
    let repo = outside.path().join("proj");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    write(&repo.join("README.md"), "hi");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);

    let worktree = WorktreeConfig {
        path_pattern: NESTED_PATH_PATTERN.into(),
        ..WorktreeConfig::default()
    };
    // An explicit rule that escapes the project fails hydration, after
    // `git worktree add` already ran.
    let manifest = HydrationManifest {
        copy: vec!["../escape".into()],
        ..HydrationManifest::default()
    };
    let err = create_worktree(
        "proj",
        &repo,
        &worktree,
        &manifest,
        &params("broken"),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(err.worktree_created(), "{err}");
    assert!(err.message().contains("worktree was created at"), "{err}");
    assert!(repo.join(".raum/broken").is_dir());
}
