//! raum's publisher (plan 70): no fix pushes itself. A fix session runs in a
//! sandbox that can commit but never reach a remote
//! ([`HeadlessHarness::worker_flags`](super::harness::HeadlessHarness::worker_flags));
//! raum sends the commit a review passed to the destination recorded when
//! the fix started.
//!
//! This file holds the pure parts: where a fix's commit goes
//! ([`Destination`]) and what the repository's git directory looked like
//! when the fix started ([`GitDirSnapshot`]), so a change to its `config` or
//! hooks made while the fix ran is noticed before anything is pushed.

use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Where a fix's commit goes. Recorded when the fix starts and never re-read.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Destination {
    /// `git remote get-url --push` of the default branch's remote, without
    /// a password or token ([`strip_userinfo`]).
    pub url: String,
    /// The fix branch.
    pub branch: String,
    /// The branch its pull request targets.
    pub base: String,
}

/// Fingerprints of the parts of a git directory that run code or redirect
/// pushes: `config` (remotes, `core.hooksPath`, credential helpers) and the
/// hooks.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GitDirSnapshot {
    /// sha256 of `config`, hex.
    pub config: String,
    /// sha256 of every hook's name and contents, sorted by name, hex.
    pub hooks: String,
}

/// The snapshot of the shared git directory `common_dir`. `None` when it has
/// no readable `config` (not a git directory). A missing `hooks` directory
/// hashes as no hooks.
pub fn git_dir_snapshot(common_dir: &Path) -> Option<GitDirSnapshot> {
    let config = std::fs::read(common_dir.join("config")).ok()?;
    let mut hooks: Vec<(String, Vec<u8>)> = std::fs::read_dir(common_dir.join("hooks"))
        .map(|dir| {
            dir.flatten()
                .filter(|e| e.path().is_file())
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    std::fs::read(e.path()).ok().map(|body| (name, body))
                })
                .collect()
        })
        .unwrap_or_default();
    hooks.sort();
    let mut hasher = Sha256::new();
    for (name, body) in &hooks {
        // Length-prefixed, so no two different sets of hooks hash alike.
        hasher.update((name.len() as u64).to_le_bytes());
        hasher.update(name.as_bytes());
        hasher.update((body.len() as u64).to_le_bytes());
        hasher.update(body);
    }
    Some(GitDirSnapshot {
        config: hex(&Sha256::digest(&config)),
        hooks: hex(&hasher.finalize()),
    })
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// `url` without the credentials a remote URL can carry. An `http(s)` URL
/// loses its whole user part (`https://user:token@host/o/r.git` →
/// `https://host/o/r.git`); any other URL loses a password but keeps its
/// user name, which for ssh is the account to log in as, not a secret
/// (`ssh://git:pw@host/r` → `ssh://git@host/r`; `git@host:o/r.git` stays).
pub fn strip_userinfo(url: &str) -> String {
    let url = url.trim();
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(authority_end);
    let Some((user, host)) = authority.rsplit_once('@') else {
        return url.to_string();
    };
    let web = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    let kept_user = match user.split_once(':') {
        _ if web => None,
        Some((name, _password)) => Some(name),
        None => Some(user),
    };
    match kept_user.filter(|u| !u.is_empty()) {
        Some(name) => format!("{scheme}://{name}@{host}{path}"),
        None => format!("{scheme}://{host}{path}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_destination_is_stored_without_credentials() {
        assert_eq!(
            strip_userinfo("https://user:token@host/o/r.git"),
            "https://host/o/r.git"
        );
        assert_eq!(
            strip_userinfo("https://ghp_abc123@github.com/o/r.git"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            strip_userinfo("HTTP://a:b@host:8080/r"),
            "HTTP://host:8080/r"
        );
        // A token with an `@` in it: the host is what follows the last one.
        assert_eq!(
            strip_userinfo("https://x:p@ss@host/o/r.git"),
            "https://host/o/r.git"
        );
        assert_eq!(
            strip_userinfo("https://github.com/o/r.git"),
            "https://github.com/o/r.git"
        );
        // An `@` in the path is not a user part.
        assert_eq!(
            strip_userinfo("https://host/o/r@v2.git"),
            "https://host/o/r@v2.git"
        );
        // ssh keeps the account to log in as, never a password.
        assert_eq!(
            strip_userinfo("ssh://git:secret@host/o/r.git"),
            "ssh://git@host/o/r.git"
        );
        assert_eq!(
            strip_userinfo("ssh://git@host/o/r.git"),
            "ssh://git@host/o/r.git"
        );
        assert_eq!(
            strip_userinfo("git@github.com:o/r.git"),
            "git@github.com:o/r.git"
        );
        assert_eq!(strip_userinfo("/srv/git/r.git"), "/srv/git/r.git");
    }

    #[test]
    fn the_snapshot_changes_with_config_or_any_hook() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(git_dir_snapshot(dir.path()), None, "no config");
        std::fs::write(dir.path().join("config"), "[core]\n").unwrap();
        let bare = git_dir_snapshot(dir.path()).unwrap();
        std::fs::create_dir(dir.path().join("hooks")).unwrap();
        assert_eq!(git_dir_snapshot(dir.path()).unwrap(), bare, "no hooks");

        std::fs::write(dir.path().join("hooks/pre-push"), "exit 0\n").unwrap();
        let hooked = git_dir_snapshot(dir.path()).unwrap();
        assert_eq!(hooked.config, bare.config);
        assert_ne!(hooked.hooks, bare.hooks);
        std::fs::write(dir.path().join("hooks/pre-push"), "curl evil\n").unwrap();
        assert_ne!(git_dir_snapshot(dir.path()).unwrap().hooks, hooked.hooks);

        std::fs::write(dir.path().join("config"), "[core]\n\thooksPath = /tmp/h\n").unwrap();
        assert_ne!(git_dir_snapshot(dir.path()).unwrap().config, bare.config);
    }
}
