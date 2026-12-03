//! Hydration (§6.3/§6.4) — applies a [`HydrationPlan`]: copy, copy-on-write clone and
//! symlink, with path-traversal protection. [`crate::plan`] builds the plan.
//!
//! Provides both a blocking `apply_hydration` and an async-friendly `apply_hydration_async`
//! that wraps the blocking I/O in `tokio::task::spawn_blocking`. Callers in async contexts
//! (Tauri commands, other tokio-driven code paths) should prefer the async variant so the
//! reactor is never stalled on filesystem work.

use std::path::{Path, PathBuf};

use raum_core::config::HydrationManifest;
use thiserror::Error;
use tracing::{debug, warn};

use crate::plan::HydrationPlan;

#[derive(Debug, Error)]
pub enum HydrationError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("rule `{0}` escapes worktree root")]
    EscapingPath(String),
    #[error("{0}")]
    Git(String),
    #[error("blocking task join error: {0}")]
    Join(String),
}

#[derive(Debug, Default, Clone)]
pub struct HydrationReport {
    /// Copied or cloned into the worktree.
    pub copied: Vec<PathBuf>,
    pub symlinked: Vec<PathBuf>,
    /// Missing in the project root, or (automatic entries only) already
    /// present in the worktree.
    pub skipped: Vec<PathBuf>,
    /// Automatic entries that could not be cloned, with the reason. They do
    /// not fail hydration: nobody asked for these paths by name.
    pub failed: Vec<(PathBuf, String)>,
}

/// Apply the manifest's `copy` and `symlink` lists synchronously, whatever its
/// mode. Callers that want the automatic plan build it with
/// [`crate::plan_hydration`] and call [`apply_plan_with_progress`].
pub fn apply_hydration(
    source: &Path,
    target: &Path,
    manifest: &HydrationManifest,
) -> Result<HydrationReport, HydrationError> {
    apply_hydration_with_progress(source, target, manifest, |_, _| {})
}

/// [`apply_hydration`] with a per-path progress callback.
pub fn apply_hydration_with_progress<F>(
    source: &Path,
    target: &Path,
    manifest: &HydrationManifest,
    on_progress: F,
) -> Result<HydrationReport, HydrationError>
where
    F: FnMut(u64, u64),
{
    apply_plan_with_progress(
        source,
        target,
        &HydrationPlan::manual(manifest),
        on_progress,
    )
}

/// Apply `plan` synchronously, invoking `on_progress(current, total)` after
/// each path is processed. `current` is 1-indexed; `total` is the number of
/// paths in the plan. Skipped paths still tick the counter so the UI sees a
/// smooth advance even if some sources are missing on disk.
pub fn apply_plan_with_progress<F>(
    source: &Path,
    target: &Path,
    plan: &HydrationPlan,
    mut on_progress: F,
) -> Result<HydrationReport, HydrationError>
where
    F: FnMut(u64, u64),
{
    let mut report = HydrationReport::default();

    // Canonicalize the two roots once. `safe_join` needs the canonical root
    // to detect symlink escapes, and it used to recompute it — one realpath
    // syscall chain per root per rule — on every single manifest entry.
    let canon_source = canonicalize_or_self(source);
    let canon_target = canonicalize_or_self(target);

    let total = plan.len() as u64;
    let mut done: u64 = 0;
    let mut tick = |done: &mut u64| {
        *done += 1;
        on_progress(*done, total);
    };

    for rel in &plan.copy {
        let src = safe_join(source, &canon_source, rel)?;
        let dst = safe_join(target, &canon_target, rel)?;
        if !src.exists() {
            report.skipped.push(src);
            tick(&mut done);
            continue;
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if src.is_dir() {
            copy_dir_recursive(&src, &dst)?;
        } else {
            // `std::fs::copy` preserves permission bits on Unix, which satisfies §6.3's
            // "preserve file modes on copy" requirement.
            std::fs::copy(&src, &dst)?;
        }
        report.copied.push(dst);
        tick(&mut done);
    }

    for rel in &plan.clone {
        let paths = safe_join(source, &canon_source, rel)
            .and_then(|src| safe_join(target, &canon_target, rel).map(|dst| (src, dst)));
        let (src, dst) = match paths {
            Ok(paths) => paths,
            Err(error) => {
                warn!(path = %rel, %error, "hydration: could not clone, left out");
                report.failed.push((target.join(rel), error.to_string()));
                tick(&mut done);
                continue;
            }
        };
        // Never overwrite: whatever is already in the worktree was checked out
        // by git or put there by an earlier, explicit rule.
        if src.symlink_metadata().is_err() || dst.symlink_metadata().is_ok() {
            report.skipped.push(dst);
        } else {
            match clone_entry(&src, &dst) {
                Ok(()) => report.copied.push(dst),
                Err(e) => {
                    warn!(path = %rel, error = %e, "hydration: could not clone, left out");
                    report.failed.push((dst, e.to_string()));
                }
            }
        }
        tick(&mut done);
    }

    for rel in &plan.symlink {
        let src = safe_join(source, &canon_source, rel)?;
        let dst = safe_join(target, &canon_target, rel)?;
        if !src.exists() {
            report.skipped.push(src);
            tick(&mut done);
            continue;
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if dst.exists() || dst.symlink_metadata().is_ok() {
            // Replace pre-existing destination so the symlink wins.
            if dst.is_dir() && !dst.symlink_metadata()?.file_type().is_symlink() {
                std::fs::remove_dir_all(&dst)?;
            } else {
                std::fs::remove_file(&dst)?;
            }
        }
        symlink(&src, &dst)?;
        report.symlinked.push(dst);
        tick(&mut done);
    }

    debug!(
        copied = report.copied.len(),
        symlinked = report.symlinked.len(),
        skipped = report.skipped.len(),
        failed = report.failed.len(),
        "hydration applied"
    );
    Ok(report)
}

/// Carry one automatically planned path over. Directories are cloned
/// copy-on-write or not at all — a byte-for-byte copy of a `target/` could
/// fill the disk, and nobody asked for it. Single files fall back to a plain
/// copy when the volume cannot clone; symlinks are recreated as they are.
fn clone_entry(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file_type = src.symlink_metadata()?.file_type();
    if file_type.is_symlink() {
        symlink(&std::fs::read_link(src)?, dst)
    } else if file_type.is_dir() {
        clone_dir(src, dst)
    } else {
        std::fs::copy(src, dst).map(|_| ())
    }
}

/// Clone the whole directory tree at `src` to `dst` with one `clonefile(2)`
/// call: APFS shares every block between the two trees until one side writes.
/// One call for the tree is what makes this fast — measured on a 16 GB cargo
/// `target` with 75 000 files: 1.2 s, against 39 s for `cp -Rc`, which clones
/// file by file. Mode bits and symlinks are carried across verbatim.
///
/// Fails when `dst` exists or the two paths are not on the same APFS volume.
fn clone_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    let dir = std::fs::File::open(src)?;
    rustix::fs::fclonefileat(&dir, rustix::fs::CWD, dst, rustix::fs::CloneFlags::empty())?;
    Ok(())
}

/// Async-friendly wrapper: runs [`apply_hydration`] on a `tokio::task::spawn_blocking`
/// worker, avoiding blocking filesystem I/O on the runtime reactor.
pub async fn apply_hydration_async(
    source: PathBuf,
    target: PathBuf,
    manifest: HydrationManifest,
) -> Result<HydrationReport, HydrationError> {
    tokio::task::spawn_blocking(move || apply_hydration(&source, &target, &manifest))
        .await
        .map_err(|e| HydrationError::Join(e.to_string()))?
}

/// Async-friendly variant of [`apply_hydration_with_progress`]. The
/// `on_progress` closure runs inside the `spawn_blocking` worker — keep it
/// cheap (e.g. forwarding to a non-blocking `Channel::send`).
pub async fn apply_hydration_async_with_progress<F>(
    source: PathBuf,
    target: PathBuf,
    manifest: HydrationManifest,
    on_progress: F,
) -> Result<HydrationReport, HydrationError>
where
    F: FnMut(u64, u64) + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let mut on_progress = on_progress;
        apply_hydration_with_progress(&source, &target, &manifest, &mut on_progress)
    })
    .await
    .map_err(|e| HydrationError::Join(e.to_string()))?
}

/// Async-friendly variant of [`apply_plan_with_progress`].
pub async fn apply_plan_async_with_progress<F>(
    source: PathBuf,
    target: PathBuf,
    plan: HydrationPlan,
    on_progress: F,
) -> Result<HydrationReport, HydrationError>
where
    F: FnMut(u64, u64) + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        apply_plan_with_progress(&source, &target, &plan, on_progress)
    })
    .await
    .map_err(|e| HydrationError::Join(e.to_string()))?
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    if clone_tree(src, dst) {
        return Ok(());
    }
    copy_dir_walk(src, dst)
}

/// Fast paths for an explicit `copy` rule, tried before the portable walk:
/// one [`clone_dir`] call, then `cp -Rc`, which clones file by file and so
/// still works when the single call is refused.
///
/// Only taken when `dst` doesn't exist yet, so a half-finished clone can be
/// removed wholesale before the walk retries. Returns `false` on any failure —
/// non-APFS volume, cross-volume copy, missing `/bin/cp` — and the caller
/// falls back.
fn clone_tree(src: &Path, dst: &Path) -> bool {
    if dst.exists() {
        return false;
    }
    // Neither fast path may be handed a symlink: `cp -R` does not dereference
    // a symlink *operand*, so `cp -Rc link dst` recreates `dst` as a symlink,
    // turning a manifest `copy` into a `symlink` whose relative target then
    // resolves against the new worktree. The portable walk reads through the
    // link and materialises a real tree.
    if src
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return false;
    }
    if clone_dir(src, dst).is_ok() {
        return true;
    }
    let status = std::process::Command::new("/bin/cp")
        .arg("-Rc")
        .arg(src)
        .arg(dst)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    match status {
        Ok(s) if s.success() => true,
        other => {
            debug!(?src, ?dst, ?other, "clonefile copy unavailable; walking");
            let _ = std::fs::remove_dir_all(dst);
            false
        }
    }
}

fn copy_dir_walk(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_walk(&from, &to)?;
        } else if file_type.is_symlink() {
            let target = std::fs::read_link(&from)?;
            symlink(&target, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Join `rel` under `root`, rejecting anything that escapes it.
///
/// `canon_root` is the caller-hoisted canonical form of `root` (see
/// [`canonicalize_or_self`]) — passed in rather than recomputed so a
/// hundred-rule manifest does not issue a hundred redundant realpath walks.
fn safe_join(root: &Path, canon_root: &Path, rel: &str) -> Result<PathBuf, HydrationError> {
    let cleaned = PathBuf::from(rel);
    if cleaned.is_absolute() {
        return Err(HydrationError::EscapingPath(rel.to_string()));
    }
    for component in cleaned.components() {
        if matches!(
            component,
            std::path::Component::ParentDir | std::path::Component::RootDir
        ) {
            return Err(HydrationError::EscapingPath(rel.to_string()));
        }
    }
    let joined = root.join(cleaned);
    // Belt-and-suspenders: canonicalize both sides to defeat symlink escapes. Walk the
    // joined path up until we find an existing ancestor we can canonicalize.
    let canon_anchor = closest_canonical_ancestor(&joined, canon_root);
    if !canon_anchor.starts_with(canon_root) {
        warn!(?joined, "rejected path outside root");
        return Err(HydrationError::EscapingPath(rel.to_string()));
    }
    Ok(joined)
}

fn canonicalize_or_self(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Return the canonical form of `path`'s closest existing ancestor. If no ancestor
/// canonicalizes successfully, fall back to `fallback`.
fn closest_canonical_ancestor(path: &Path, fallback: &Path) -> PathBuf {
    let mut cur: Option<&Path> = Some(path);
    while let Some(p) = cur {
        if let Ok(canon) = std::fs::canonicalize(p) {
            return canon;
        }
        cur = p.parent();
    }
    fallback.to_path_buf()
}

fn symlink(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write(p: &Path, body: &str) {
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, body).unwrap();
    }

    #[test]
    fn copies_files_and_dirs() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        write(&src.path().join(".env"), "X=1");
        write(&src.path().join("config/app.toml"), "k='v'");
        let manifest = HydrationManifest {
            copy: vec![".env".into(), "config".into()],
            symlink: vec![],
            ..HydrationManifest::default()
        };
        apply_hydration(src.path(), dst.path(), &manifest).unwrap();
        assert_eq!(
            std::fs::read_to_string(dst.path().join(".env")).unwrap(),
            "X=1"
        );
        assert_eq!(
            std::fs::read_to_string(dst.path().join("config/app.toml")).unwrap(),
            "k='v'"
        );
    }

    #[test]
    fn copies_dir_recursively_with_nested_structure() {
        // Task 6.4: copy dir recursively — verify nested subtrees land intact.
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        write(&src.path().join("tree/a/b/c.txt"), "deep");
        write(&src.path().join("tree/top.txt"), "top");
        let manifest = HydrationManifest {
            copy: vec!["tree".into()],
            symlink: vec![],
            ..HydrationManifest::default()
        };
        apply_hydration(src.path(), dst.path(), &manifest).unwrap();
        assert_eq!(
            std::fs::read_to_string(dst.path().join("tree/a/b/c.txt")).unwrap(),
            "deep"
        );
        assert_eq!(
            std::fs::read_to_string(dst.path().join("tree/top.txt")).unwrap(),
            "top"
        );
    }

    #[test]
    fn creates_nested_target_dirs() {
        // Task 6.3: nested directory creation — a rule referencing a deep path must
        // cause intermediate target dirs to be materialised.
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        write(&src.path().join("deep/inner/file.txt"), "hi");
        let manifest = HydrationManifest {
            copy: vec!["deep/inner/file.txt".into()],
            symlink: vec![],
            ..HydrationManifest::default()
        };
        // Note: dst.path() exists (tempdir), but deep/inner does not — the implementation
        // must create both levels before copying the file.
        assert!(!dst.path().join("deep").exists());
        let report = apply_hydration(src.path(), dst.path(), &manifest).unwrap();
        assert_eq!(report.copied.len(), 1);
        assert!(dst.path().join("deep/inner").is_dir());
        assert_eq!(
            std::fs::read_to_string(dst.path().join("deep/inner/file.txt")).unwrap(),
            "hi"
        );
    }

    #[test]
    fn copy_preserves_file_modes() {
        // Task 6.3: preserve file modes on copy (std::fs::copy preserves perms on unix).
        use std::os::unix::fs::PermissionsExt;
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let script = src.path().join("run.sh");
        write(&script, "#!/bin/sh\necho hi\n");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let manifest = HydrationManifest {
            copy: vec!["run.sh".into()],
            symlink: vec![],
            ..HydrationManifest::default()
        };
        apply_hydration(src.path(), dst.path(), &manifest).unwrap();
        let copied_meta = std::fs::metadata(dst.path().join("run.sh")).unwrap();
        let mode = copied_meta.permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "copy preserved unix mode bits");
    }

    #[test]
    fn dir_copy_preserves_modes_and_inner_symlinks() {
        // Guards the macOS `cp -Rc` clone fast path against the portable walk:
        // whichever runs, exec bits and symlinks inside the tree survive.
        use std::os::unix::fs::PermissionsExt;
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        write(&src.path().join("tree/nested/run.sh"), "#!/bin/sh\n");
        std::fs::set_permissions(
            src.path().join("tree/nested/run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        symlink(Path::new("nested/run.sh"), &src.path().join("tree/link")).unwrap();
        let manifest = HydrationManifest {
            copy: vec!["tree".into()],
            symlink: vec![],
            ..HydrationManifest::default()
        };
        apply_hydration(src.path(), dst.path(), &manifest).unwrap();
        let mode = std::fs::metadata(dst.path().join("tree/nested/run.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o755);
        assert!(
            dst.path()
                .join("tree/link")
                .symlink_metadata()
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn copying_a_symlinked_dir_materialises_a_real_tree() {
        // A `copy` rule whose source is a symlink to a directory must produce an
        // independent directory, not a symlink (macOS `cp -Rc` would do the latter).
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        write(&src.path().join("real/inner.txt"), "payload");
        symlink(Path::new("real"), &src.path().join("linked")).unwrap();
        let manifest = HydrationManifest {
            copy: vec!["linked".into()],
            symlink: vec![],
            ..HydrationManifest::default()
        };
        apply_hydration(src.path(), dst.path(), &manifest).unwrap();
        let meta = dst.path().join("linked").symlink_metadata().unwrap();
        assert!(
            meta.file_type().is_dir(),
            "copy operand must not stay a symlink"
        );
        assert_eq!(
            std::fs::read_to_string(dst.path().join("linked/inner.txt")).unwrap(),
            "payload"
        );
    }

    #[test]
    fn symlinks_dirs() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        std::fs::create_dir_all(src.path().join("node_modules")).unwrap();
        let manifest = HydrationManifest {
            copy: vec![],
            symlink: vec!["node_modules".into()],
            ..HydrationManifest::default()
        };
        apply_hydration(src.path(), dst.path(), &manifest).unwrap();
        let meta = dst.path().join("node_modules").symlink_metadata().unwrap();
        assert!(meta.file_type().is_symlink());
    }

    #[test]
    fn symlink_wins_over_duplicate_copy() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        std::fs::create_dir_all(src.path().join(".claude")).unwrap();
        let manifest = HydrationManifest {
            copy: vec![".claude".into()],
            symlink: vec![".claude".into()],
            ..HydrationManifest::default()
        };
        apply_hydration(src.path(), dst.path(), &manifest).unwrap();
        let meta = dst.path().join(".claude").symlink_metadata().unwrap();
        assert!(meta.file_type().is_symlink());
    }

    #[test]
    fn missing_source_is_skipped() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let manifest = HydrationManifest {
            copy: vec!["missing.txt".into()],
            symlink: vec!["also_missing".into()],
            ..HydrationManifest::default()
        };
        let report = apply_hydration(src.path(), dst.path(), &manifest).unwrap();
        assert!(report.copied.is_empty());
        assert!(report.symlinked.is_empty());
        assert_eq!(report.skipped.len(), 2);
    }

    #[test]
    fn rejects_escaping_path_parent_dir() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let manifest = HydrationManifest {
            copy: vec!["../oops".into()],
            symlink: vec![],
            ..HydrationManifest::default()
        };
        let err = apply_hydration(src.path(), dst.path(), &manifest).unwrap_err();
        assert!(matches!(err, HydrationError::EscapingPath(_)));
    }

    #[test]
    fn rejects_absolute_rule_path() {
        // Task 6.3: reject absolute paths in rules.
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let manifest = HydrationManifest {
            copy: vec!["/etc/passwd".into()],
            symlink: vec![],
            ..HydrationManifest::default()
        };
        let err = apply_hydration(src.path(), dst.path(), &manifest).unwrap_err();
        assert!(matches!(err, HydrationError::EscapingPath(_)));
    }

    #[test]
    fn rejects_nested_parent_traversal() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let manifest = HydrationManifest {
            copy: vec!["subdir/../../oops".into()],
            symlink: vec![],
            ..HydrationManifest::default()
        };
        let err = apply_hydration(src.path(), dst.path(), &manifest).unwrap_err();
        assert!(matches!(err, HydrationError::EscapingPath(_)));
    }

    #[test]
    fn progress_callback_ticks_per_rule_and_reaches_total() {
        // Two copy rules + one symlink = three ticks; the last tick must be (3, 3).
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        write(&src.path().join("a.txt"), "a");
        write(&src.path().join("b.txt"), "b");
        std::fs::create_dir_all(src.path().join("link_target")).unwrap();
        let manifest = HydrationManifest {
            copy: vec!["a.txt".into(), "b.txt".into()],
            symlink: vec!["link_target".into()],
            ..HydrationManifest::default()
        };
        let mut ticks: Vec<(u64, u64)> = Vec::new();
        let report = apply_hydration_with_progress(src.path(), dst.path(), &manifest, |c, t| {
            ticks.push((c, t));
        })
        .unwrap();
        assert_eq!(report.copied.len(), 2);
        assert_eq!(report.symlinked.len(), 1);
        assert_eq!(ticks, vec![(1, 3), (2, 3), (3, 3)]);
    }

    #[test]
    fn progress_callback_ticks_for_skipped_rules() {
        // Missing source still ticks the counter so the UI doesn't appear stuck.
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let manifest = HydrationManifest {
            copy: vec!["missing.txt".into()],
            symlink: vec![],
            ..HydrationManifest::default()
        };
        let mut ticks: Vec<(u64, u64)> = Vec::new();
        apply_hydration_with_progress(src.path(), dst.path(), &manifest, |c, t| {
            ticks.push((c, t));
        })
        .unwrap();
        assert_eq!(ticks, vec![(1, 1)]);
    }

    #[tokio::test]
    async fn async_variant_applies_hydration() {
        // Task 6.3: apply_hydration_async wraps blocking I/O correctly.
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        write(&src.path().join("file.txt"), "async hi");
        let manifest = HydrationManifest {
            copy: vec!["file.txt".into()],
            symlink: vec![],
            ..HydrationManifest::default()
        };
        let report =
            apply_hydration_async(src.path().to_path_buf(), dst.path().to_path_buf(), manifest)
                .await
                .unwrap();
        assert_eq!(report.copied.len(), 1);
        assert_eq!(
            std::fs::read_to_string(dst.path().join("file.txt")).unwrap(),
            "async hi"
        );
    }

    fn clone_plan(paths: &[&str]) -> HydrationPlan {
        HydrationPlan {
            clone: paths.iter().map(|p| (*p).to_string()).collect(),
            ..HydrationPlan::default()
        }
    }

    #[test]
    fn plan_clones_directories_files_and_links() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        write(&src.path().join("node_modules/pkg/index.js"), "pkg");
        write(&src.path().join("apps/web/.env"), "X=1");
        symlink(Path::new("node_modules"), &src.path().join("deps")).unwrap();
        let plan = clone_plan(&["node_modules", "apps/web/.env", "deps"]);
        let report = apply_plan_with_progress(src.path(), dst.path(), &plan, |_, _| {}).unwrap();
        assert_eq!(report.copied.len(), 3);
        assert!(report.failed.is_empty());
        assert_eq!(
            std::fs::read_to_string(dst.path().join("node_modules/pkg/index.js")).unwrap(),
            "pkg"
        );
        assert_eq!(
            std::fs::read_to_string(dst.path().join("apps/web/.env")).unwrap(),
            "X=1"
        );
        assert_eq!(
            std::fs::read_link(dst.path().join("deps")).unwrap(),
            Path::new("node_modules")
        );
    }

    #[test]
    fn plan_never_reads_through_a_linked_directory_out_of_the_project() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        let outside = tempdir().unwrap();
        write(&outside.path().join("secret.txt"), "outside");
        symlink(outside.path(), &src.path().join("ext")).unwrap();
        let report = apply_plan_with_progress(
            src.path(),
            dst.path(),
            &clone_plan(&["ext/secret.txt", "../escape", "/etc/hosts"]),
            |_, _| {},
        )
        .unwrap();
        assert!(report.copied.is_empty());
        assert_eq!(report.failed.len(), 3);
        assert!(!dst.path().join("ext").exists());
    }

    #[test]
    fn cloned_tree_is_independent_of_the_original() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        write(&src.path().join("target/out.bin"), "original");
        let plan = clone_plan(&["target"]);
        apply_plan_with_progress(src.path(), dst.path(), &plan, |_, _| {}).unwrap();
        std::fs::write(dst.path().join("target/out.bin"), "changed").unwrap();
        assert_eq!(
            std::fs::read_to_string(src.path().join("target/out.bin")).unwrap(),
            "original"
        );
    }

    #[test]
    fn plan_clone_never_overwrites_what_the_worktree_has() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        write(&src.path().join("gen/file.txt"), "from root");
        write(&dst.path().join("gen/file.txt"), "checked out");
        let plan = clone_plan(&["gen", "missing"]);
        let report = apply_plan_with_progress(src.path(), dst.path(), &plan, |_, _| {}).unwrap();
        assert!(report.copied.is_empty());
        assert_eq!(report.skipped.len(), 2);
        assert_eq!(
            std::fs::read_to_string(dst.path().join("gen/file.txt")).unwrap(),
            "checked out"
        );
    }

    #[test]
    fn plan_progress_counts_every_path() {
        let src = tempdir().unwrap();
        let dst = tempdir().unwrap();
        write(&src.path().join("a"), "a");
        write(&src.path().join("b"), "b");
        write(&src.path().join("c"), "c");
        let plan = HydrationPlan {
            copy: vec!["a".into()],
            clone: vec!["b".into()],
            symlink: vec!["c".into()],
            ..HydrationPlan::default()
        };
        let mut ticks = Vec::new();
        apply_plan_with_progress(src.path(), dst.path(), &plan, |cur, tot| {
            ticks.push((cur, tot));
        })
        .unwrap();
        assert_eq!(ticks, vec![(1, 3), (2, 3), (3, 3)]);
    }
}
