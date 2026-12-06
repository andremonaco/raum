//! raum's publisher (plan 70): no fix pushes itself. A fix session runs in a
//! sandbox that can commit but never reach a remote
//! ([`HeadlessHarness::worker_flags`](super::harness::HeadlessHarness::worker_flags));
//! raum sends the commit a review passed to the destination recorded when
//! the fix started.
//!
//! This file holds the pure parts: where a fix's commit goes
//! ([`Destination`]), what the repository's git directory looked like
//! when the fix started ([`GitDirSnapshot`]), so a change to its `config` or
//! hooks made while the fix ran is noticed before anything is pushed, which
//! changes wait for the developer's click ([`held_paths`],
//! [`secret_shaped`]), and the sentences the publisher says. The pushing is
//! `commands/doppel/publish.rs`; the held push is a duty
//! ([`super::duty::publish`]).

use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::secrets::redact_text;

/// Why a commit waits for the developer's click before raum pushes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HeldReason {
    Ci,
    Publishing,
    AgentInstructions,
    GitHooks,
    DoppelSettings,
    SecretShaped,
    OutsideText,
}

impl HeldReason {
    /// What the question says the fix changes.
    #[must_use]
    pub fn phrase(self) -> &'static str {
        match self {
            Self::Ci => "how CI runs",
            Self::Publishing => "how releases are published",
            Self::AgentInstructions => "instructions your agents read",
            Self::GitHooks => "git hooks",
            Self::DoppelSettings => "doppel's own settings",
            Self::SecretShaped => "something that looks like a secret",
            Self::OutsideText => "work based on text from outside the project",
        }
    }
}

/// Paths whose change waits for a click, with why. Matched against the
/// repository-relative paths a fix changes, ignoring case (a checkout on
/// macOS reads `claude.md` as `CLAUDE.md`): `*` within one directory,
/// `**/` any number of directories, a trailing `/**` everything below.
pub const HELD_PATHS: &[(&str, HeldReason)] = &[
    (".github/workflows/**", HeldReason::Ci),
    (".github/actions/**", HeldReason::Ci),
    (".github/dependabot.yml", HeldReason::Ci),
    (".gitlab-ci.yml", HeldReason::Ci),
    (".circleci/**", HeldReason::Ci),
    (".buildkite/**", HeldReason::Ci),
    ("azure-pipelines.yml", HeldReason::Ci),
    ("release-plz.toml", HeldReason::Publishing),
    (".goreleaser.*", HeldReason::Publishing),
    ("**/.npmrc", HeldReason::Publishing),
    ("fly.toml", HeldReason::Publishing),
    ("vercel.json", HeldReason::Publishing),
    ("netlify.toml", HeldReason::Publishing),
    ("render.yaml", HeldReason::Publishing),
    ("**/Dockerfile", HeldReason::Publishing),
    ("**/AGENTS.md", HeldReason::AgentInstructions),
    ("**/CLAUDE.md", HeldReason::AgentInstructions),
    (".claude/**", HeldReason::AgentInstructions),
    (".codex/**", HeldReason::AgentInstructions),
    ("opencode.json", HeldReason::AgentInstructions),
    (".opencode/**", HeldReason::AgentInstructions),
    (".mcp.json", HeldReason::AgentInstructions),
    ("DOPPEL.md", HeldReason::DoppelSettings),
    (".raum/**", HeldReason::DoppelSettings),
    (".raum.toml", HeldReason::DoppelSettings),
    (".githooks/**", HeldReason::GitHooks),
    (".husky/**", HeldReason::GitHooks),
    ("lefthook.yml", HeldReason::GitHooks),
    (".pre-commit-config.yaml", HeldReason::GitHooks),
    ("prek.toml", HeldReason::GitHooks),
];

/// The changed paths that wait for a click, each with its first reason,
/// in the order given.
#[must_use]
pub fn held_paths(changed: &[String]) -> Vec<(String, HeldReason)> {
    changed
        .iter()
        .filter_map(|path| {
            HELD_PATHS
                .iter()
                .find(|(glob, _)| glob_matches(glob, path))
                .map(|(_, why)| (path.clone(), *why))
        })
        .collect()
}

/// `glob` matches the repository-relative `path`, ignoring case.
fn glob_matches(glob: &str, path: &str) -> bool {
    let glob = glob.to_lowercase();
    let path = path.trim_start_matches("./").to_lowercase();
    let globs: Vec<&str> = glob.split('/').collect();
    let parts: Vec<&str> = path.split('/').collect();
    segments_match(&globs, &parts)
}

fn segments_match(globs: &[&str], parts: &[&str]) -> bool {
    match globs.split_first() {
        None => parts.is_empty(),
        // A trailing `**`: everything below, at least one more segment.
        Some((&"**", [])) => !parts.is_empty(),
        Some((&"**", rest)) => (0..=parts.len()).any(|skip| segments_match(rest, &parts[skip..])),
        Some((glob, rest)) => parts.split_first().is_some_and(|(part, parts)| {
            segment_matches(glob.as_bytes(), part.as_bytes()) && segments_match(rest, parts)
        }),
    }
}

/// One path segment against one glob segment: `*` any run, `?` one byte.
fn segment_matches(glob: &[u8], text: &[u8]) -> bool {
    match glob.split_first() {
        None => text.is_empty(),
        Some((b'*', rest)) => (0..=text.len()).any(|skip| segment_matches(rest, &text[skip..])),
        Some((b'?', rest)) => !text.is_empty() && segment_matches(rest, &text[1..]),
        Some((c, rest)) => text.first() == Some(c) && segment_matches(rest, &text[1..]),
    }
}

/// The files of a unified `diff` that add a line [`redact_text`] would
/// change: a key, a token, a password, any long opaque word. Removed lines
/// and the diff's own headers do not count.
#[must_use]
pub fn secret_shaped_paths(diff: &str) -> Vec<String> {
    let mut file = String::new();
    let mut found: Vec<String> = Vec::new();
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ ") {
            file = path.strip_prefix("b/").unwrap_or(path).to_string();
        } else if let Some(added) = line.strip_prefix('+') {
            if redact_text(added) != added && !found.contains(&file) {
                found.push(file.clone());
            }
        }
    }
    found
}

/// The diff adds something [`redact_text`] would redact.
#[must_use]
pub fn secret_shaped(diff: &str) -> bool {
    !secret_shaped_paths(diff).is_empty()
}

/// The first seven characters of a commit.
#[must_use]
pub fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// The question a held push asks: what the fix changes and where raum would
/// push it. `reasons` in any order and with repeats; `paths` at most ten,
/// then "and {n} more", in parentheses: after a colon the thread's own
/// redaction would read "secret: src/cfg.rs" as a credential and hide it.
#[must_use]
pub fn hold_question(
    title: &str,
    reasons: &[HeldReason],
    paths: &[String],
    sha: &str,
    branch: &str,
    repo: &str,
) -> String {
    let mut reasons = reasons.to_vec();
    reasons.sort();
    reasons.dedup();
    let phrases: Vec<&str> = reasons.iter().map(|r| r.phrase()).collect();
    let what = match phrases.split_last() {
        None => "something raum asks you about first".to_string(),
        Some((last, [])) => (*last).to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    };
    let listed = match paths.len() {
        0 => String::new(),
        n if n <= 10 => format!(" ({})", paths.join(", ")),
        n => format!(" ({} and {} more)", paths[..10].join(", "), n - 10),
    };
    format!(
        "The fix for \"{title}\" changes {what}{listed}. Push commit {} to `{branch}` on {repo} and open the pull request?",
        short_sha(sha)
    )
}

/// The question a held line for the instruction file asks: its commit
/// grew past the line the developer allowed (a reviewer's edit on top, or
/// more than one file).
#[must_use]
pub fn convention_hold_question(
    line: &str,
    paths: &[String],
    sha: &str,
    branch: &str,
    repo: &str,
) -> String {
    let listed = match paths.len() {
        0 => String::new(),
        n if n <= 10 => format!(" ({})", paths.join(", ")),
        n => format!(" ({} and {} more)", paths[..10].join(", "), n - 10),
    };
    format!(
        "The commit for the line \"{}\" now changes more than that line{listed}. Push commit {} to \
         `{branch}` on {repo} and open the pull request?",
        clip_line(line, 60),
        short_sha(sha)
    )
}

/// The pull request title of a line for the instruction file.
#[must_use]
pub fn convention_title(line: &str) -> String {
    format!("Write down for agents: {}", clip_line(line, 60))
}

/// The pull request body of a line for the instruction file: the line, the
/// developer's own words with their dates, and who proposed it. Redacted.
#[must_use]
pub fn convention_pr_body(line: &str, quotes: &[(String, String)]) -> String {
    use std::fmt::Write as _;
    let mut body = format!("{}\n\n", line.trim());
    let _ = write!(
        body,
        "You gave your agents this instruction {} times:\n\n",
        quotes.len()
    );
    for (day, quote) in quotes {
        let _ = writeln!(body, "- {day}: \"{}\"", quote.trim());
    }
    body.push_str("\nProposed by doppel from your own prompts; you allowed it in the chat.");
    redact_text(&body)
}

/// The commit message of a line for the instruction file: subject, how
/// often it was asked for, and the trailer that names it.
#[must_use]
pub fn convention_commit_message(
    line: &str,
    times: usize,
    days: &[String],
    id: &str,
) -> [String; 3] {
    [
        format!("docs: {}", clip_line(line, 60)),
        format!("Asked for {times} times: {}.", days.join(", ")),
        format!("Doppel-Convention: {id}"),
    ]
}

/// `line` on one line, at most `max` characters (an ellipsis when cut).
fn clip_line(line: &str, max: usize) -> String {
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let mut out: String = line.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// What the card says when raum leaves a committed fix to the developer.
#[must_use]
pub fn handed_over(branch: &str, worktree: &str, reason: &str) -> String {
    format!("The fix is committed on `{branch}` in {worktree}. {reason}")
}

/// What the chat says when raum leaves a committed line for the instruction
/// file to the developer.
#[must_use]
pub fn convention_handed_over(branch: &str, worktree: &str, reason: &str) -> String {
    format!("The line is committed on `{branch}` in {worktree}. {reason}")
}

/// The developer typed into the fix session (or another session sent to it).
pub const TAKEN_OVER: &str = "You took over the fix; push it yourself when it is ready.";
/// No review gate, no push.
pub const GATE_OFF: &str = "The review gate is off, so raum does not push doppel's fixes.";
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

/// The event when the repository's git `config` or hooks changed while the
/// fix ran. Nothing is pushed.
#[must_use]
pub fn git_settings_changed(branch: &str) -> String {
    format!(
        "The fix on `{branch}` changed git settings or hooks of the repository. Nothing was pushed; look at `.git/config` and `.git/hooks`."
    )
}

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
    body.push_str(" after it was reviewed.");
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

    fn paths(list: &[&str]) -> Vec<String> {
        list.iter().map(|p| (*p).to_string()).collect()
    }

    #[test]
    fn held_paths_cover_ci_publishing_instructions_hooks_settings() {
        let cases = [
            (".github/workflows/ci.yml", Some(HeldReason::Ci)),
            (".github/actions/setup/action.yml", Some(HeldReason::Ci)),
            (".github/dependabot.yml", Some(HeldReason::Ci)),
            (".gitlab-ci.yml", Some(HeldReason::Ci)),
            (".circleci/config.yml", Some(HeldReason::Ci)),
            ("release-plz.toml", Some(HeldReason::Publishing)),
            (".goreleaser.yaml", Some(HeldReason::Publishing)),
            ("web/.npmrc", Some(HeldReason::Publishing)),
            (".npmrc", Some(HeldReason::Publishing)),
            ("services/api/Dockerfile", Some(HeldReason::Publishing)),
            ("fly.toml", Some(HeldReason::Publishing)),
            ("AGENTS.md", Some(HeldReason::AgentInstructions)),
            ("crates/x/CLAUDE.md", Some(HeldReason::AgentInstructions)),
            ("docs/claude.md", Some(HeldReason::AgentInstructions)),
            (".claude/settings.json", Some(HeldReason::AgentInstructions)),
            (".codex/config.toml", Some(HeldReason::AgentInstructions)),
            (".mcp.json", Some(HeldReason::AgentInstructions)),
            ("opencode.json", Some(HeldReason::AgentInstructions)),
            ("DOPPEL.md", Some(HeldReason::DoppelSettings)),
            (".raum.toml", Some(HeldReason::DoppelSettings)),
            (".raum/watches.toml", Some(HeldReason::DoppelSettings)),
            (".githooks/pre-push", Some(HeldReason::GitHooks)),
            (".husky/pre-commit", Some(HeldReason::GitHooks)),
            ("lefthook.yml", Some(HeldReason::GitHooks)),
            (".pre-commit-config.yaml", Some(HeldReason::GitHooks)),
            ("prek.toml", Some(HeldReason::GitHooks)),
            // Ordinary code and paths that only look similar.
            ("src/main.rs", None),
            ("docs/workflows.md", None),
            ("sub/.github/workflows/ci.yml", None),
            ("docs/DOPPEL.md", None),
            ("Dockerfile.md", None),
            (".github/workflows", None),
            ("my.raum.toml", None),
        ];
        for (path, want) in cases {
            let got = held_paths(&paths(&[path]));
            assert_eq!(got.first().map(|(_, r)| *r), want, "{path}");
        }
        let got = held_paths(&paths(&["src/a.rs", ".husky/pre-push", "AGENTS.md"]));
        assert_eq!(
            got,
            vec![
                (".husky/pre-push".to_string(), HeldReason::GitHooks),
                ("AGENTS.md".to_string(), HeldReason::AgentInstructions),
            ]
        );
    }

    #[test]
    fn a_secret_shaped_diff_is_held() {
        let diff = "diff --git a/src/cfg.rs b/src/cfg.rs\nindex 4b825dc642cb6eb9a060e54bf8d69288fbee4904..e69de29bb2d1d6434b8b29ae775ad8c2e48c5391 100644\n--- a/src/cfg.rs\n+++ b/src/cfg.rs\n@@ -1 +1,2 @@\n fn main() {}\n+const KEY: &str = \"ghp_0123456789abcdefghijklmnopqrstuvwxyzAB\";\n";
        assert!(secret_shaped(diff));
        assert_eq!(secret_shaped_paths(diff), vec!["src/cfg.rs".to_string()]);
        // Headers and an ordinary change are not; nor is a removed secret.
        let plain = "diff --git a/src/a.rs b/src/a.rs\nindex 4b825dc642cb6eb9a060e54bf8d69288fbee4904..e69de29bb2d1d6434b8b29ae775ad8c2e48c5391 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n-let password = \"hunter2hunter2\";\n+let total = items.len() + 1;\n";
        assert!(!secret_shaped(plain));
        assert!(!secret_shaped(""));
    }

    #[test]
    fn the_hold_question_says_what_and_where() {
        let q = hold_question(
            "Fix the flaky test",
            &[HeldReason::GitHooks, HeldReason::Ci, HeldReason::Ci],
            &paths(&[".github/workflows/ci.yml", ".husky/pre-push"]),
            "0123456789abcdef",
            "doppel/fix-aa0001",
            "github.com/o/r",
        );
        assert_eq!(
            q,
            "The fix for \"Fix the flaky test\" changes how CI runs and git hooks (.github/workflows/ci.yml, .husky/pre-push). Push commit 0123456 to `doppel/fix-aa0001` on github.com/o/r and open the pull request?"
        );
        let many: Vec<String> = (0..13).map(|i| format!("f{i}")).collect();
        let q = hold_question("t", &[HeldReason::OutsideText], &many, "abc", "b", "r");
        assert!(
            q.contains(" (f0, f1, f2, f3, f4, f5, f6, f7, f8, f9 and 3 more)."),
            "{q}"
        );
        let q = hold_question("t", &[HeldReason::OutsideText], &[], "abc", "b", "r");
        assert!(
            q.contains("changes work based on text from outside the project. Push"),
            "{q}"
        );
        assert!(!q.contains('\u{2014}'), "no em dash: {q}");
        // What the thread keeps of it is what was asked.
        let q = hold_question(
            "t",
            &[HeldReason::SecretShaped],
            &["src/cfg.rs".to_string()],
            "abc",
            "b",
            "r",
        );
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
            "Prepared by doppel in a session that could not push; raum pushed commit 0123456 after it was reviewed."
        ));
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
