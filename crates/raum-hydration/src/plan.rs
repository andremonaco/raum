//! Hydration planning: turn a project's [`HydrationManifest`] into the concrete
//! list of paths a new worktree receives.
//!
//! In `manual` mode the plan is the manifest's `copy` and `symlink` lists. In
//! `auto` mode (the default) raum works the list out itself: a fresh worktree
//! lacks exactly the paths git ignores — dependencies, build output, env files,
//! local config — so the plan is every gitignored path of the project root,
//! each carried over as a copy-on-write clone. A clone shares its blocks with
//! the original until one side changes them, so it costs next to no disk and,
//! unlike a symlink, a worktree can never change another worktree's files.
//!
//! A few paths are left out of an automatic plan because a copy would be wrong:
//! other worktrees that live inside the project root, raum's own `.raum`
//! folder, and Python virtual
//! environments, which hard-code their own location.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use raum_core::config::{HydrationManifest, HydrationMode};
use serde::Serialize;

use crate::hydrate::HydrationError;
use crate::worktree::worktree_list;

/// Why an automatic plan leaves a gitignored path out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LeftOutReason {
    /// Listed in the manifest's `exclude`.
    Excluded,
    /// Another git worktree of the same repository.
    Worktree,
    /// A Python virtual environment: its scripts and editable installs point
    /// at the directory it was created in, so a copy would run the original's
    /// code. It has to be recreated (a `postCreate` script).
    Virtualenv,
}

/// A gitignored path an automatic plan does not carry over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOut {
    pub path: String,
    pub reason: LeftOutReason,
}

/// What hydration will do, path by path. All paths are relative to the project
/// root and forward-slashed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HydrationPlan {
    /// Copied because the manifest lists them. A failure aborts hydration.
    pub copy: Vec<String>,
    /// Cloned copy-on-write because the automatic plan found them. Never
    /// overwrites, never falls back to a full copy of a directory, and a path
    /// that cannot be cloned is reported instead of failing the worktree.
    pub clone: Vec<String>,
    /// Symlinked back to the project root because the manifest lists them.
    pub symlink: Vec<String>,
    /// Gitignored paths the automatic plan leaves out, with the reason.
    pub left_out: Vec<LeftOut>,
}

impl HydrationPlan {
    /// The plan that applies exactly the manifest's `copy` and `symlink` lists.
    #[must_use]
    pub fn manual(manifest: &HydrationManifest) -> Self {
        let symlink: Vec<String> = manifest.symlink.iter().map(|p| normalize(p)).collect();
        let copy = manifest
            .copy
            .iter()
            .map(|p| normalize(p))
            .filter(|p| !symlink.contains(p))
            .collect();
        Self {
            copy,
            symlink,
            ..Self::default()
        }
    }

    /// Number of paths the plan acts on.
    #[must_use]
    pub fn len(&self) -> usize {
        self.copy.len() + self.clone.len() + self.symlink.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// OS-generated metadata files that are never worth carrying into a worktree
/// or showing in a file tree. Checked against a single path component.
#[must_use]
pub fn is_noise_filename(name: &str) -> bool {
    matches!(
        name,
        ".DS_Store"
            | "Thumbs.db"
            | "ehthumbs.db"
            | "Desktop.ini"
            | ".localized"
            | ".Spotlight-V100"
            | ".Trashes"
            | ".fseventsd"
            | ".AppleDouble"
            | ".TemporaryItems"
    ) || name.starts_with("._")
}

/// raum's folder inside a project root (`<root>/.raum/<branch>` worktrees).
const RAUM_DIR: &str = ".raum";

/// Build the hydration plan for worktrees of the project rooted at `source`.
///
/// Read-only. In `auto` mode it runs `git ls-files` and `git worktree list` in
/// `source`, then checks collapsed ignored directories for virtual environments
/// before planning whole-directory clones.
pub fn plan_hydration(
    source: &Path,
    manifest: &HydrationManifest,
) -> Result<HydrationPlan, HydrationError> {
    if manifest.mode == HydrationMode::Manual {
        return Ok(HydrationPlan::manual(manifest));
    }

    let mut planner = Planner {
        source,
        copy: manifest.copy.iter().map(|p| normalize(p)).collect(),
        symlink: manifest.symlink.iter().map(|p| normalize(p)).collect(),
        exclude: manifest.exclude.iter().map(|p| normalize(p)).collect(),
        worktrees: nested_worktrees(source)?,
        virtualenvs: BTreeSet::new(),
        visited: BTreeSet::new(),
        plan: HydrationPlan::default(),
    };
    let ignored = list_ignored(source)?;
    for (rel, is_dir) in &ignored {
        if *is_dir {
            planner.find_virtualenvs(rel);
        }
    }
    for (rel, is_dir) in ignored {
        planner.visit(&rel, is_dir);
    }

    // Paths the manifest lists that are not gitignored (or sit inside something
    // that was left out) still apply, exactly as they do in manual mode.
    let Planner {
        copy,
        symlink,
        visited,
        mut plan,
        ..
    } = planner;
    for rel in &symlink {
        if !visited.contains(rel) {
            plan.symlink.push(rel.clone());
        }
    }
    for rel in &copy {
        if !visited.contains(rel) && !symlink.contains(rel) {
            plan.copy.push(rel.clone());
        }
    }
    Ok(plan)
}

struct Planner<'a> {
    source: &'a Path,
    copy: BTreeSet<String>,
    symlink: BTreeSet<String>,
    exclude: BTreeSet<String>,
    /// Other worktrees located inside `source`, relative to it.
    worktrees: BTreeSet<String>,
    virtualenvs: BTreeSet<String>,
    visited: BTreeSet<String>,
    plan: HydrationPlan,
}

impl Planner<'_> {
    fn visit(&mut self, rel: &str, is_dir: bool) {
        if rel.rsplit('/').next().is_some_and(is_noise_filename) {
            return;
        }
        self.visited.insert(rel.to_string());
        if self.exclude.contains(rel) || self.has_excluded_ancestor(rel) {
            self.leave_out(rel, LeftOutReason::Excluded);
        } else if self.symlink.contains(rel) {
            self.plan.symlink.push(rel.to_string());
        } else if self.copy.contains(rel) {
            self.plan.copy.push(rel.to_string());
        } else if self.worktrees.contains(rel) {
            self.leave_out(rel, LeftOutReason::Worktree);
        } else if rel == RAUM_DIR {
            // raum's own folder in the project root: it holds the nested
            // worktrees, and whatever else is in there (a folder git no longer
            // lists as a worktree, say) is not project state.
        } else if self.virtualenvs.contains(rel) {
            self.leave_out(rel, LeftOutReason::Virtualenv);
        } else if is_dir && self.has_decision_beneath(rel) {
            // Something inside this directory is treated differently (a nested
            // worktree, virtual environment, or manifest entry), so it cannot be cloned
            // in one piece: decide its children one by one instead.
            for (child, child_is_dir) in children(self.source, rel) {
                self.visit(&child, child_is_dir);
            }
        } else {
            self.plan.clone.push(rel.to_string());
        }
    }

    /// Git collapses ignored directory trees. Look through real directories
    /// once, before choosing which parts can be cloned in one operation.
    fn find_virtualenvs(&mut self, rel: &str) {
        let mut pending = vec![rel.to_string()];
        while let Some(dir) = pending.pop() {
            if dir == RAUM_DIR
                || self.worktrees.contains(&dir)
                || self.exclude.contains(&dir)
                || self.symlink.contains(&dir)
                || self.copy.contains(&dir)
                || dir.rsplit('/').next().is_some_and(is_noise_filename)
            {
                continue;
            }
            let path = self.source.join(&dir);
            if path.join("pyvenv.cfg").is_file() {
                self.virtualenvs.insert(dir);
                continue;
            }
            let Ok(entries) = std::fs::read_dir(path) else {
                continue;
            };
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_dir())
                    && let Ok(name) = entry.file_name().into_string()
                {
                    pending.push(format!("{dir}/{name}"));
                }
            }
        }
    }

    fn leave_out(&mut self, rel: &str, reason: LeftOutReason) {
        self.plan.left_out.push(LeftOut {
            path: rel.to_string(),
            reason,
        });
    }

    /// Whether a directory above `rel` is excluded. Git lists ignored paths
    /// one by one inside a directory that also holds tracked files, so
    /// excluding `config` has to cover the `config/.env` it lists.
    fn has_excluded_ancestor(&self, rel: &str) -> bool {
        rel.match_indices('/')
            .any(|(at, _)| self.exclude.contains(&rel[..at]))
    }

    fn has_decision_beneath(&self, rel: &str) -> bool {
        let prefix = format!("{rel}/");
        [
            &self.worktrees,
            &self.exclude,
            &self.symlink,
            &self.copy,
            &self.virtualenvs,
        ]
        .into_iter()
        .any(|set| {
            set.range(prefix.clone()..)
                .next()
                .is_some_and(|p| p.starts_with(&prefix))
        })
    }
}

/// Manifest paths are compared as written by `git ls-files`: relative, forward
/// slashes, no `./` prefix, no trailing slash.
fn normalize(path: &str) -> String {
    let trimmed = path.trim();
    let trimmed = trimmed.strip_prefix("./").unwrap_or(trimmed);
    trimmed.trim_end_matches('/').to_string()
}

/// Immediate children of `rel`, sorted, as `(relative path, is a real directory)`.
/// A symlink to a directory counts as a file: it is carried over as a link.
fn children(source: &Path, rel: &str) -> Vec<(String, bool)> {
    let Ok(entries) = std::fs::read_dir(source.join(rel)) else {
        return Vec::new();
    };
    let mut out: Vec<(String, bool)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            Some((format!("{rel}/{name}"), is_dir))
        })
        .collect();
    out.sort();
    out
}

/// Every gitignored path under `source` as `(relative path, is directory)`,
/// sorted. A directory that holds nothing git tracks or would offer to add is
/// one entry, however much is inside it.
///
/// `--no-empty-directory` is deliberately not passed: with it git drops an
/// ignored directory whose parent also holds untracked files. Without it git
/// repeats the directories inside a listed directory, which are removed here.
pub fn list_ignored(source: &Path) -> Result<Vec<(String, bool)>, HydrationError> {
    let out = Command::new("git")
        .current_dir(source)
        .args([
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ])
        .output()
        .map_err(|e| HydrationError::Git(format!("git ls-files: {e}")))?;
    if !out.status.success() {
        return Err(HydrationError::Git(format!(
            "git ls-files: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let mut raw: Vec<&str> = out
        .stdout
        .split(|b| *b == 0)
        .filter_map(|raw| std::str::from_utf8(raw).ok())
        .filter(|raw| !raw.is_empty())
        .collect();
    raw.sort_unstable();
    let mut entries: Vec<(String, bool)> = Vec::with_capacity(raw.len());
    let mut covering_dir: Option<&str> = None;
    for path in raw {
        if covering_dir.is_some_and(|dir| path.starts_with(dir)) {
            continue;
        }
        let is_dir = path.ends_with('/');
        if is_dir {
            covering_dir = Some(path);
        }
        entries.push((path.trim_end_matches('/').to_string(), is_dir));
    }
    Ok(entries)
}

/// Worktrees of the repository that live inside `source`, relative to it.
fn nested_worktrees(source: &Path) -> Result<BTreeSet<String>, HydrationError> {
    let canon_source = std::fs::canonicalize(source)?;
    let entries = worktree_list(source)
        .map_err(|e| HydrationError::Git(format!("git worktree list: {e}")))?;
    Ok(entries
        .into_iter()
        .filter_map(|entry| {
            let path = std::fs::canonicalize(&entry.path).unwrap_or(entry.path);
            let rel = path.strip_prefix(&canon_source).ok()?.to_str()?.to_string();
            (!rel.is_empty()).then_some(rel)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::{TempDir, tempdir};

    fn git(repo: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(repo)
            .args(args)
            .output()
            .unwrap();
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

    /// A committed repo that ignores the usual local state, with that state on disk.
    fn repo() -> TempDir {
        let dir = tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.email", "t@example.com"]);
        git(root, &["config", "user.name", "t"]);
        write(
            &root.join(".gitignore"),
            "node_modules/\n.env\n.venv/\n.DS_Store\n.raum/\n",
        );
        write(&root.join("src/main.rs"), "fn main() {}");
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "init"]);
        write(&root.join(".env"), "KEY=1");
        write(&root.join("node_modules/a/index.js"), "a");
        write(&root.join("node_modules/b/index.js"), "b");
        write(&root.join("packages/web/node_modules/c/index.js"), "c");
        write(&root.join(".venv/pyvenv.cfg"), "home = /usr/bin");
        write(&root.join(".DS_Store"), "");
        dir
    }

    fn auto() -> HydrationManifest {
        HydrationManifest::default()
    }

    #[test]
    fn nested_virtualenvs_are_left_out_of_collapsed_ignored_directories() {
        let dir = repo();
        let root = dir.path();
        write(&root.join(".git/info/exclude"), ".venvs/\n");
        write(&root.join(".venvs/tool/env/pyvenv.cfg"), "home = /usr/bin");
        write(&root.join(".venvs/tool/metadata.txt"), "keep");
        write(&root.join(".venvs/shared/cache.txt"), "keep");
        let plan = plan_hydration(root, &auto()).unwrap();
        assert!(plan.left_out.contains(&LeftOut {
            path: ".venvs/tool/env".into(),
            reason: LeftOutReason::Virtualenv,
        }));
        assert!(plan.clone.contains(&".venvs/tool/metadata.txt".into()));
        assert!(plan.clone.contains(&".venvs/shared".into()));
        assert!(!plan.clone.contains(&".venvs".into()));
        assert!(!plan.clone.contains(&".venvs/tool".into()));
    }

    #[test]
    fn auto_is_the_default_mode() {
        assert_eq!(HydrationManifest::default().mode, HydrationMode::Auto);
    }

    #[test]
    fn auto_clones_every_ignored_path_and_nothing_tracked() {
        let dir = repo();
        let plan = plan_hydration(dir.path(), &auto()).unwrap();
        assert_eq!(plan.clone, vec![".env", "node_modules", "packages"]);
        assert!(plan.copy.is_empty());
        assert!(plan.symlink.is_empty());
    }

    #[test]
    fn auto_finds_ignored_directories_next_to_tracked_and_new_files() {
        let dir = repo();
        let root = dir.path();
        write(&root.join("apps/api/main.rs"), "fn main() {}");
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "api"]);
        write(&root.join("apps/api/node_modules/d/index.js"), "d");
        write(&root.join("apps/admin/draft.txt"), "not committed yet");
        write(&root.join("apps/admin/node_modules/e/index.js"), "e");
        let plan = plan_hydration(root, &auto()).unwrap();
        assert!(plan.clone.contains(&"apps/api/node_modules".to_string()));
        assert!(plan.clone.contains(&"apps/admin/node_modules".to_string()));
        // Work in progress that is not ignored stays where it is.
        assert!(!plan.clone.iter().any(|p| p == "apps" || p == "apps/admin"));
    }

    #[test]
    fn auto_leaves_virtualenvs_out_with_a_reason() {
        let dir = repo();
        let plan = plan_hydration(dir.path(), &auto()).unwrap();
        assert_eq!(
            plan.left_out,
            vec![LeftOut {
                path: ".venv".into(),
                reason: LeftOutReason::Virtualenv,
            }]
        );
    }

    #[test]
    fn auto_never_copies_another_worktree() {
        let dir = repo();
        let root = dir.path();
        write(&root.join(".git/info/exclude"), "trees/\n");
        git(root, &["worktree", "add", "-q", "-b", "feat", "trees/feat"]);
        write(&root.join("trees/notes.txt"), "kept");
        let plan = plan_hydration(root, &auto()).unwrap();
        assert!(plan.left_out.contains(&LeftOut {
            path: "trees/feat".into(),
            reason: LeftOutReason::Worktree,
        }));
        // The folder that holds the worktree is split up, not dropped.
        assert!(plan.clone.contains(&"trees/notes.txt".to_string()));
        assert!(!plan.clone.iter().any(|p| p == "trees" || p == "trees/feat"));
    }

    #[test]
    fn auto_never_carries_raums_own_folder() {
        let dir = repo();
        let root = dir.path();
        git(root, &["worktree", "add", "-q", "-b", "feat", ".raum/feat"]);
        write(&root.join(".raum/stale-worktree/node_modules/x.js"), "x");
        let plan = plan_hydration(root, &auto()).unwrap();
        assert!(!plan.clone.iter().any(|p| p.starts_with(".raum")));
    }

    #[test]
    fn manifest_lists_adjust_single_paths() {
        let dir = repo();
        let manifest = HydrationManifest {
            copy: vec![".venv".into()],
            symlink: vec!["node_modules/".into()],
            exclude: vec!["./.env".into()],
            ..HydrationManifest::default()
        };
        let plan = plan_hydration(dir.path(), &manifest).unwrap();
        assert_eq!(plan.symlink, vec!["node_modules"]);
        assert_eq!(plan.copy, vec![".venv"]);
        assert_eq!(plan.clone, vec!["packages"]);
        assert_eq!(
            plan.left_out,
            vec![LeftOut {
                path: ".env".into(),
                reason: LeftOutReason::Excluded,
            }]
        );
    }

    #[test]
    fn excluding_a_path_inside_a_directory_splits_the_directory() {
        let dir = repo();
        let manifest = HydrationManifest {
            exclude: vec!["node_modules/b".into()],
            ..HydrationManifest::default()
        };
        let plan = plan_hydration(dir.path(), &manifest).unwrap();
        assert!(plan.clone.contains(&"node_modules/a".to_string()));
        assert!(
            !plan
                .clone
                .iter()
                .any(|p| p == "node_modules" || p == "node_modules/b")
        );
    }

    #[test]
    fn excluding_a_tracked_directory_covers_the_ignored_files_inside_it() {
        let dir = repo();
        let root = dir.path();
        write(&root.join("config/app.toml"), "tracked");
        git(root, &["add", "config/app.toml"]);
        git(root, &["commit", "-q", "-m", "config"]);
        // `.env` is ignored everywhere, so git lists `config/.env` on its own.
        write(&root.join("config/.env"), "SECRET=1");
        write(&root.join("config/nested/.env"), "SECRET=2");
        let manifest = HydrationManifest {
            exclude: vec!["config/".into()],
            ..HydrationManifest::default()
        };
        let plan = plan_hydration(root, &manifest).unwrap();
        assert!(
            !plan.clone.iter().any(|p| p.starts_with("config/")),
            "{:?}",
            plan.clone
        );
        assert!(plan.left_out.contains(&LeftOut {
            path: "config/.env".into(),
            reason: LeftOutReason::Excluded,
        }));
        // A sibling that merely shares the prefix is not covered.
        let manifest = HydrationManifest {
            exclude: vec!["conf".into()],
            ..HydrationManifest::default()
        };
        let plan = plan_hydration(root, &manifest).unwrap();
        assert!(plan.clone.contains(&"config/.env".to_string()));
    }

    #[test]
    fn listed_paths_that_are_not_ignored_still_apply() {
        let dir = repo();
        let manifest = HydrationManifest {
            copy: vec!["src".into()],
            ..HydrationManifest::default()
        };
        let plan = plan_hydration(dir.path(), &manifest).unwrap();
        assert_eq!(plan.copy, vec!["src"]);
    }

    #[test]
    fn manual_mode_uses_only_the_lists() {
        let dir = repo();
        let manifest = HydrationManifest {
            mode: HydrationMode::Manual,
            copy: vec![".env".into(), "node_modules".into()],
            symlink: vec!["node_modules".into()],
            ..HydrationManifest::default()
        };
        let plan = plan_hydration(dir.path(), &manifest).unwrap();
        assert_eq!(plan.copy, vec![".env"]);
        assert_eq!(plan.symlink, vec!["node_modules"]);
        assert!(plan.clone.is_empty());
        assert!(plan.left_out.is_empty());
    }

    #[test]
    fn auto_outside_a_git_repository_is_an_error() {
        let dir = tempdir().unwrap();
        assert!(matches!(
            plan_hydration(dir.path(), &auto()),
            Err(HydrationError::Git(_))
        ));
    }
}
