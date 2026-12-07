//! raum's publisher: no fix pushes itself. A fix session runs in a sandbox
//! that can commit but never reach a remote
//! ([`HeadlessHarness::worker_flags`](super::harness::HeadlessHarness::worker_flags));
//! once its commit passed the project's review gate (when that is on),
//! doppel asks once in the chat whether to push it, and Allow makes raum
//! push exactly that commit to the destination recorded when the fix
//! started and open the pull request. Where the developer let doppel push
//! on its own (`[doppel] push = "auto"`, offered by [`super::trust`]), raum
//! pushes a reviewed commit without asking, except a fix whose brief came
//! from outside text, or one that changes how the project is built,
//! published or instructed ([`asks_first`]): those always ask.
//!
//! This file holds the pure parts: where a fix's commit goes
//! ([`Destination`]), which changes always ask, and the sentences the
//! publisher says. The pushing is `commands/doppel/publish.rs`; the question
//! is a duty ([`super::duty::publish`]).

use serde::{Deserialize, Serialize};

use super::secrets::redact_text;

/// The first seven characters of a commit.
#[must_use]
pub fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// What a fix can change that raum always asks about before pushing it,
/// whatever the developer let doppel do on its own: `(path, what it
/// changes)`. A path ending in `/` covers everything below it, one starting
/// with `*/` is a file of that name in any directory, anything else is one
/// file at the root. Compared ignoring case: macOS reads `claude.md` as
/// `CLAUDE.md`.
const ASKS_FIRST: &[(&str, &str)] = &[
    (".github/workflows/", "CI"),
    (".github/actions/", "CI"),
    (".github/dependabot.yml", "CI"),
    (".gitlab-ci.yml", "CI"),
    (".circleci/", "CI"),
    (".buildkite/", "CI"),
    ("azure-pipelines.yml", "CI"),
    ("release-plz.toml", "how releases are published"),
    (".goreleaser.yml", "how releases are published"),
    (".goreleaser.yaml", "how releases are published"),
    ("*/.npmrc", "how releases are published"),
    ("*/dockerfile", "how releases are published"),
    ("fly.toml", "how releases are published"),
    ("vercel.json", "how releases are published"),
    ("netlify.toml", "how releases are published"),
    ("render.yaml", "how releases are published"),
    ("*/agents.md", "what agents read"),
    ("*/claude.md", "what agents read"),
    (".claude/", "what agents read"),
    (".codex/", "what agents read"),
    (".opencode/", "what agents read"),
    ("opencode.json", "what agents read"),
    (".mcp.json", "what agents read"),
    (".githooks/", "git hooks"),
    (".husky/", "git hooks"),
    ("lefthook.yml", "git hooks"),
    (".pre-commit-config.yaml", "git hooks"),
    ("prek.toml", "git hooks"),
    ("doppel.md", "doppel's own instructions"),
    (".raum.toml", "doppel's own instructions"),
];

/// Why a fix changing `changed` (repository-relative paths) is asked about
/// even where doppel may push on its own: one clause for the question ("it
/// changes CI and git hooks"), or `None` when nothing in it needs that.
#[must_use]
pub fn asks_first(changed: &[String]) -> Option<String> {
    let touches = |rule: &str, path: &str| match (rule.strip_prefix("*/"), rule.ends_with('/')) {
        (Some(name), _) => path == name || path.ends_with(&format!("/{name}")),
        (None, true) => path.starts_with(rule),
        (None, false) => path == rule,
    };
    let mut what: Vec<&str> = Vec::new();
    for path in changed {
        let path = path.trim_start_matches("./").to_lowercase();
        for (rule, changes) in ASKS_FIRST {
            if touches(rule, &path) && !what.contains(changes) {
                what.push(changes);
            }
        }
    }
    let (last, rest) = what.split_last()?;
    Some(match rest {
        [] => format!("it changes {last}"),
        _ => format!("it changes {} and {last}", rest.join(", ")),
    })
}

/// The one question before raum pushes a fix: what is committed where,
/// and whether to push it. `files`: how many files the commit changes
/// against its base; `why`: [`asks_first`]'s clause, when it has one.
#[must_use]
pub fn push_question(
    title: &str,
    branch: &str,
    sha: &str,
    files: usize,
    why: Option<&str>,
) -> String {
    let files = match files {
        1 => "1 file".to_string(),
        n => format!("{n} files"),
    };
    let why = why.map(|why| format!(", and {why}")).unwrap_or_default();
    format!(
        "The fix for \"{title}\" is committed on `{branch}` (commit {}, {files}){why}. Push it and open the pull request?",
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
/// The fix's branch is on the remote already, at another commit than the
/// one raum would push: someone else pushed it.
pub const ON_THE_REMOTE: &str =
    "The branch is already on the remote, so raum did not push over it.";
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
            None,
        );
        assert_eq!(
            q,
            "The fix for \"Fix the flaky test\" is committed on `doppel/fix-aa0001` (commit 0123456, 2 files). Push it and open the pull request?"
        );
        assert!(push_question("t", "b", "abc", 1, None).contains("(commit abc, 1 file)."));
        // A change that always asks says why, in one clause.
        let ci = push_question("t", "b", "abc", 1, Some("it changes CI"));
        assert!(
            ci.ends_with(
                "(commit abc, 1 file), and it changes CI. Push it and open the pull request?"
            ),
            "{ci}"
        );
        for q in [q, ci] {
            assert!(!q.contains('\u{2014}'), "no em dash: {q}");
            // What the thread keeps of it is what was asked.
            assert_eq!(redact_text(&q), q);
        }
    }

    /// The one rule for what always asks before a push: CI, publishing,
    /// what agents read, git hooks and doppel's own files, by plain path.
    #[test]
    fn a_change_to_how_the_project_is_built_published_or_instructed_always_asks() {
        let ci = Some("it changes CI");
        let publishing = Some("it changes how releases are published");
        let agents = Some("it changes what agents read");
        let hooks = Some("it changes git hooks");
        let doppel = Some("it changes doppel's own instructions");
        let table: &[(&str, Option<&str>)] = &[
            (".github/workflows/ci.yml", ci),
            ("./.github/workflows/release.yml", ci),
            (".github/actions/setup/action.yml", ci),
            (".github/dependabot.yml", ci),
            (".gitlab-ci.yml", ci),
            (".circleci/config.yml", ci),
            (".buildkite/pipeline.yml", ci),
            ("azure-pipelines.yml", ci),
            ("release-plz.toml", publishing),
            (".goreleaser.yaml", publishing),
            (".npmrc", publishing),
            ("packages/web/.npmrc", publishing),
            ("Dockerfile", publishing),
            ("services/api/Dockerfile", publishing),
            ("fly.toml", publishing),
            ("vercel.json", publishing),
            ("netlify.toml", publishing),
            ("render.yaml", publishing),
            ("AGENTS.md", agents),
            ("crates/core/AGENTS.md", agents),
            ("claude.md", agents),
            (".claude/settings.json", agents),
            (".codex/config.toml", agents),
            (".opencode/agent/x.md", agents),
            ("opencode.json", agents),
            (".mcp.json", agents),
            (".githooks/pre-push", hooks),
            (".husky/pre-commit", hooks),
            ("lefthook.yml", hooks),
            (".pre-commit-config.yaml", hooks),
            ("prek.toml", hooks),
            ("DOPPEL.md", doppel),
            (".raum.toml", doppel),
            // Everything else is the fix's own business.
            ("src/cache.rs", None),
            ("README.md", None),
            ("docs/ci.md", None),
            (".github/workflows-old/ci.yml", None),
            ("src/.github/workflows/ci.yml", None),
            ("Dockerfile.dev", None),
            ("my-agents.md", None),
            ("docs/DOPPEL.md", None),
            ("sub/.raum.toml", None),
            ("vendor/fly.toml", None),
        ];
        for (path, want) in table {
            assert_eq!(
                asks_first(&[(*path).to_string()]).as_deref(),
                *want,
                "{path}"
            );
        }
        assert_eq!(asks_first(&[]), None);
        // Several reasons, each once, in one clause.
        let changed = [
            "src/a.rs",
            ".github/workflows/ci.yml",
            "AGENTS.md",
            ".github/workflows/release.yml",
            ".husky/pre-commit",
        ]
        .map(str::to_string);
        assert_eq!(
            asks_first(&changed).as_deref(),
            Some("it changes CI, what agents read and git hooks")
        );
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
