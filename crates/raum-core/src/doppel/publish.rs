//! raum's publisher: no fix pushes itself. A fix session runs in a sandbox
//! that can commit but never reach a remote
//! ([`HeadlessHarness::worker_flags`](super::harness::HeadlessHarness::worker_flags));
//! once its commit passed the project's review gate (when that is on),
//! doppel asks once in the chat whether to push it, and Allow makes raum
//! push exactly that commit to the destination recorded when the fix
//! started and open the pull request. Where the developer let doppel push
//! on its own (`[doppel] push = "auto"`, offered by [`super::trust`]), raum
//! pushes a reviewed commit without asking, except a fix whose brief came
//! from outside text: that always asks.
//!
//! This file holds the pure parts: where a fix's commit goes
//! ([`Destination`]) and the sentences the publisher says. The pushing is
//! `commands/doppel/publish.rs`; the question is a duty
//! ([`super::duty::publish`]).

use serde::{Deserialize, Serialize};

use super::secrets::redact_text;

/// The first seven characters of a commit.
#[must_use]
pub fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// The one question before raum pushes a fix: what is committed where,
/// and whether to push it. `files`: how many files the commit changes
/// against its base.
#[must_use]
pub fn push_question(title: &str, branch: &str, sha: &str, files: usize) -> String {
    let files = match files {
        1 => "1 file".to_string(),
        n => format!("{n} files"),
    };
    format!(
        "The fix for \"{title}\" is committed on `{branch}` (commit {}, {files}). Push it and open the pull request?",
        short_sha(sha)
    )
}

/// What the card says when raum leaves a committed fix to the developer.
#[must_use]
pub fn handed_over(branch: &str, worktree: &str, reason: &str) -> String {
    format!("The fix is committed on `{branch}` in {worktree}. {reason}")
}

/// The developer typed into the fix session (or another session sent to it).
pub const TAKEN_OVER: &str = "You took over the fix; push it yourself when it is ready.";
/// `[doppel] push = "off"` for the project.
pub const PUSH_OFF: &str = "Pushing doppel's fixes is off for this project.";
/// The fix's branch is the branch its pull request would target.
pub const DEFAULT_BRANCH: &str = "The fix is on the default branch, and raum never pushes to that.";
/// The project has nowhere to push.
pub const NO_REMOTE: &str = "This project has no remote to push to.";
/// Reviewers changed the fix again and again.
pub const REVIEW_ROUNDS: &str =
    "The reviewers kept changing it, so raum stopped; look at it before you push it.";
/// The branch on the remote has commits that are not the fix's.
pub const REMOTE_MOVED: &str =
    "The branch on the remote has commits raum did not review, so raum did not push.";
/// The fix's base could not be found, so what it changes is unknown.
pub const UNKNOWN_CHANGE: &str = "raum could not tell what the fix changes, so it did not push.";

/// The reason given when the review did not pass. `logs`: the reviewers'
/// log files.
#[must_use]
pub fn review_not_passed(failed: bool, detail: Option<&str>, logs: &[String]) -> String {
    let head = if failed {
        "A reviewer asked for changes".to_string()
    } else {
        match detail.map(str::trim).filter(|d| !d.is_empty()) {
            Some(detail) => format!(
                "The review did not finish ({})",
                detail.trim_end_matches('.')
            ),
            None => "The review did not finish".to_string(),
        }
    };
    if logs.is_empty() {
        format!("{head}, so raum did not push.")
    } else {
        format!(
            "{head}, so raum did not push. The reviewers' logs: {}.",
            logs.join(", ")
        )
    }
}

/// The pull request's body: why, the evidence, the commits' own messages
/// (the fix brief asks for what changed and which checks ran), and who
/// pushed. Redacted.
#[must_use]
pub fn pr_body(why: &str, evidence: &[String], commits: &str, sha: &str) -> String {
    let mut body = String::new();
    if !why.trim().is_empty() {
        body.push_str(why.trim());
        body.push_str("\n\n");
    }
    let evidence: Vec<&String> = evidence
        .iter()
        .filter(|e| !e.trim().is_empty())
        .take(5)
        .collect();
    if !evidence.is_empty() {
        for e in evidence {
            body.push_str("- ");
            body.push_str(e.trim());
            body.push('\n');
        }
        body.push('\n');
    }
    if !commits.trim().is_empty() {
        body.push_str(commits.trim());
        body.push_str("\n\n");
    }
    body.push_str("Prepared by doppel in a session that could not push; raum pushed commit ");
    body.push_str(short_sha(sha));
    body.push('.');
    redact_text(&body)
}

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
    fn the_push_question_says_what_where_and_which_commit() {
        let q = push_question(
            "Fix the flaky test",
            "doppel/fix-aa0001",
            "0123456789abcdef",
            2,
        );
        assert_eq!(
            q,
            "The fix for \"Fix the flaky test\" is committed on `doppel/fix-aa0001` (commit 0123456, 2 files). Push it and open the pull request?"
        );
        assert!(push_question("t", "b", "abc", 1).contains("(commit abc, 1 file)."));
        assert!(!q.contains('\u{2014}'), "no em dash: {q}");
        // What the thread keeps of it is what was asked.
        assert_eq!(redact_text(&q), q);
    }

    #[test]
    fn the_pull_request_body_is_redacted_and_says_who_pushed() {
        let body = pr_body(
            "The cache key ignores the tenant.",
            &["src/cache.rs:12".to_string()],
            "Key the cache by tenant\n\nChecks: cargo test (passed).\ntoken=ghp_0123456789abcdefghijklmnopqrstuvwxyzAB",
            "0123456789",
        );
        assert!(body.starts_with("The cache key ignores the tenant.\n\n- src/cache.rs:12\n"));
        assert!(body.contains("Checks: cargo test (passed)."));
        assert!(!body.contains("ghp_0123"), "{body}");
        assert!(body.ends_with(
            "Prepared by doppel in a session that could not push; raum pushed commit 0123456."
        ));
    }
}
