//! The pull request of every worktree of one repository, in one `gh` call.
//!
//! `gh pr view` answers "which PR does the branch checked out here have" one
//! worktree at a time, and each answer costs a process and a GraphQL query that
//! also pulls the first hundred commits with their authors. This module asks
//! the same question for a whole repository at once: one
//! `gh api graphql` with an aliased `pullRequests(headRefName: …)` connection
//! per branch, decoded into the exact [`PullRequest`] values the `gh pr view`
//! path produces.
//!
//! It mirrors gh's own lookup (`gh` 2.93, `PullRequestForBranch`):
//!
//! * the branch comes from the worktree's `HEAD` file (no process);
//! * among the PRs whose head is that branch, newest first, an `OPEN` one wins,
//!   then the most recent merged or closed one; a PR from a fork never matches
//!   a local branch; on the repository's default branch only an open PR counts;
//!   `branch.<name>.gh-merge-base` restricts the base, as in gh.
//!
//! Where gh would resolve the head differently — a branch tracking or pushing
//! to a remote other than `origin`, `push.default = upstream` with a renamed
//! upstream, a `refs/pull/<n>/head` checkout from `gh pr checkout`, an
//! `origin` push refspec, or a repository whose gh base remote is not `origin`
//! (an `upstream`/`github` remote, `gh repo set-default`) — the path is
//! [`Lookup::Delegate`]d to `gh pr view` itself, so those setups keep exactly
//! the old behaviour at the old cost. One `git config` per read decides it.
//!
//! Two of gh's export quirks are reproduced on purpose so both paths produce
//! equal values: a `CheckRun` timestamp GitHub reports as `null` becomes
//! `0001-01-01T00:00:00Z` (which `types.rs` then reads as unset for either
//! path), and the commit count stops at gh's one page of 100.
//! A PR with more than a page of checks is read with `gh pr view`, which pages
//! through them.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer};

use super::types::{PullRequest, RawAuthor, RawCheck, RawPr, null_string};
use crate::git::git_cmd;

/// Branches per GraphQL request. A branch costs about a fifth of a rate-limit
/// point (one PR page, then a commit and a check page per PR): measured with
/// `rateLimit(dryRun: true)`, up to five branches cost 1 point, ten cost 2 and
/// twenty cost 4 — the same 1 point per worktree `gh pr view` costs, divided
/// by five, in one process. Twenty stays far under every query limit.
pub(super) const MAX_HEADS_PER_QUERY: usize = 20;

/// PRs fetched per branch, newest first. gh asks for 30; a branch rarely has
/// more than a handful, and the ones that do (the default branch, a fork-heavy
/// `patch-1`) are crowded by fork PRs that never match anyway.
const PRS_PER_HEAD: u32 = 10;

/// gh's `--json commits` is one page of the PR's commits, unpaginated.
const GH_COMMITS_PAGE: u64 = 100;

/// What gh prints for a `CheckRun` timestamp GitHub reports as `null` (a Go
/// zero `time.Time`).
const GH_ZERO_TIME: &str = "0001-01-01T00:00:00Z";

/// The `Accept` header gh's own PR queries send (`mergeStateStatus`).
pub(super) const MERGE_INFO_ACCEPT: &str = "Accept: application/vnd.github.merge-info-preview+json";

/// The `git config` keys that decide how gh finds a branch's PR.
const CONFIG_KEYS: &str = r"^(remote\..+\.(url|gh-resolved|push)|remote\.pushdefault|branch\..+\.(remote|merge|pushremote|gh-merge-base)|push\.default)$";

/* ---------- git side ---------- */

/// How one worktree's pull request is found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Lookup {
    /// In the batched query: same-repo PRs whose head is `head`, into `base`
    /// when the branch names one.
    Batch { head: String, base: Option<String> },
    /// Detached `HEAD`: no branch, so no pull request.
    Detached,
    /// The branch's config routes it somewhere the batch does not model; ask
    /// `gh pr view` in the worktree.
    Delegate,
    /// The worktree's `HEAD` cannot be read — it is gone or not a checkout.
    Unreadable,
}

/// What a worktree's `HEAD` points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum HeadState {
    Branch(String),
    Detached,
    Unreadable,
}

/// Parse a `HEAD` file: `ref: refs/heads/<branch>`, or an object id when
/// detached.
pub(super) fn parse_head(raw: &str) -> HeadState {
    let raw = raw.trim();
    if raw.is_empty() {
        return HeadState::Unreadable;
    }
    match raw.strip_prefix("ref:").map(str::trim) {
        Some(target) => match target.strip_prefix("refs/heads/") {
            Some(branch) if !branch.is_empty() => HeadState::Branch(branch.to_string()),
            _ => HeadState::Detached,
        },
        None => HeadState::Detached,
    }
}

/// The git dir of the worktree at `path`: `.git` itself, or what a linked
/// worktree's `.git` file points at.
fn git_dir_of(path: &Path) -> Option<PathBuf> {
    let dot_git = path.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let raw = std::fs::read_to_string(&dot_git).ok()?;
    let pointer = Path::new(raw.strip_prefix("gitdir:")?.trim());
    Some(if pointer.is_absolute() {
        pointer.to_path_buf()
    } else {
        path.join(pointer)
    })
}

/// The branch checked out at `path`, from its `HEAD` file. Re-read on every
/// poll: a branch can change between two of them.
pub(super) fn head_of(path: &Path) -> HeadState {
    git_dir_of(path)
        .and_then(|dir| std::fs::read_to_string(dir.join("HEAD")).ok())
        .map_or(HeadState::Unreadable, |raw| parse_head(&raw))
}

/// The handful of `git config` entries gh's branch lookup depends on.
#[derive(Debug, Default, Clone)]
pub(super) struct GitConfig {
    /// `(key, value)` in file order. Section and variable names come back
    /// lowercase from git; subsections (branch and remote names) keep case.
    entries: Vec<(String, String)>,
}

impl GitConfig {
    /// Parse `git config -z --get-regexp` output: `key\nvalue\0` per entry.
    pub(super) fn parse_z(raw: &str) -> Self {
        let entries = raw
            .split('\0')
            .filter(|e| !e.is_empty())
            .map(|e| match e.split_once('\n') {
                Some((key, value)) => (key.to_string(), value.to_string()),
                None => (e.to_string(), String::new()),
            })
            .collect();
        Self { entries }
    }

    /// Read the entries for the repository at `anchor`. No match (git exits
    /// 1) or no repository is an empty config.
    fn read(anchor: &str) -> Self {
        git_cmd(anchor)
            .args(["config", "-z", "--get-regexp", CONFIG_KEYS])
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| Self::parse_z(&String::from_utf8_lossy(&out.stdout)))
            .unwrap_or_default()
    }

    /// Last value wins, as in git.
    fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn branch(&self, branch: &str, var: &str) -> Option<&str> {
        self.get(&format!("branch.{branch}.{var}"))
    }

    /// `(remote, variable, value)` for every `remote.<name>.<var>` entry.
    fn remote_entries(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        self.entries.iter().filter_map(|(k, v)| {
            let (name, var) = k.strip_prefix("remote.")?.rsplit_once('.')?;
            Some((name, var, v.as_str()))
        })
    }

    /// Whether gh's base repository is `origin`. gh takes a remote marked by
    /// `gh repo set-default` (`gh-resolved`), else the first of `upstream`,
    /// `github`, `origin`.
    pub(super) fn base_is_origin(&self) -> bool {
        let marked: Vec<&str> = self
            .remote_entries()
            .filter(|(_, var, _)| *var == "gh-resolved")
            .map(|(name, _, _)| name)
            .collect();
        if !marked.is_empty() {
            return marked.iter().all(|name| *name == "origin");
        }
        !self.remote_entries().any(|(name, var, _)| {
            var == "url"
                && (name.eq_ignore_ascii_case("upstream") || name.eq_ignore_ascii_case("github"))
        })
    }

    /// How the PR of local branch `branch` is found. Batched when gh would
    /// look for a same-repo PR whose head is `branch` itself; delegated
    /// whenever the config could make gh look anywhere else.
    pub(super) fn lookup(&self, branch: &str) -> Lookup {
        let merge = self.branch(branch, "merge");
        // `gh pr checkout` of a fork PR: gh finds it by number.
        if merge.is_some_and(|m| m.starts_with("refs/pull/")) {
            return Lookup::Delegate;
        }
        // Pushing or tracking elsewhere makes the head live in another repo.
        // `.` is a local upstream, which gh reads as "same repo".
        let pushes_elsewhere = self
            .branch(branch, "pushremote")
            .or_else(|| self.get("remote.pushdefault"))
            .is_some_and(|r| r != "origin");
        let tracks_elsewhere = self
            .branch(branch, "remote")
            .is_some_and(|r| r != "origin" && r != ".");
        // A push refspec renames the remote branch.
        let renames_on_push = self.get("remote.origin.push").is_some();
        // `push.default = upstream` pushes to the merge ref's name.
        let pushes_to_upstream_name =
            matches!(self.get("push.default"), Some("upstream" | "tracking"))
                && merge.is_some_and(|m| m != format!("refs/heads/{branch}"));
        if pushes_elsewhere || tracks_elsewhere || renames_on_push || pushes_to_upstream_name {
            return Lookup::Delegate;
        }
        Lookup::Batch {
            head: branch.to_string(),
            base: self
                .branch(branch, "gh-merge-base")
                .filter(|b| !b.is_empty())
                .map(str::to_string),
        }
    }
}

/// How to look up each of `paths`, all worktrees of the repository at
/// `anchor`. Blocking: one `git config` plus a `HEAD` read per path.
pub(super) fn plan_lookups(anchor: &str, paths: &[String]) -> Vec<Lookup> {
    let config = GitConfig::read(anchor);
    let base_is_origin = config.base_is_origin();
    paths
        .iter()
        .map(|path| match head_of(Path::new(path)) {
            HeadState::Branch(branch) if base_is_origin => config.lookup(&branch),
            HeadState::Branch(_) => Lookup::Delegate,
            HeadState::Detached => Lookup::Detached,
            HeadState::Unreadable => Lookup::Unreadable,
        })
        .collect()
}

/* ---------- the query ---------- */

/// The GraphQL document for `heads` branches: variables `$h0…$hN`, one
/// `pullRequests` alias each, every PR with exactly the fields
/// `PR_VIEW_FIELDS` asks `gh pr view` for.
pub(super) fn batch_query(heads: usize) -> String {
    use std::fmt::Write as _;
    let mut vars = String::from("$owner: String!, $repo: String!");
    let mut aliases = String::new();
    for i in 0..heads {
        let _ = write!(vars, ", $h{i}: String!");
        let _ = write!(
            aliases,
            "\n    h{i}: pullRequests(headRefName: $h{i}, first: {PRS_PER_HEAD}, \
             orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ ...pr }} }}"
        );
    }
    format!(
        "query({vars}) {{\n  repository(owner: $owner, name: $repo) {{\n    \
         defaultBranchRef {{ name }}{aliases}\n  }}\n}}\n{PR_FRAGMENT}"
    )
}

const PR_FRAGMENT: &str = r"fragment pr on PullRequest {
  number title url state isDraft
  author { __typename login }
  baseRefName headRefName headRefOid isCrossRepository
  reviewDecision mergeable mergeStateStatus updatedAt
  commits { totalCount }
  statusCheckRollup: commits(last: 1) { nodes { commit { statusCheckRollup { contexts(first: 100) {
    pageInfo { hasNextPage }
    nodes {
      __typename
      ... on CheckRun { name status conclusion startedAt completedAt detailsUrl
                        checkSuite { workflowRun { workflow { name } } } }
      ... on StatusContext { context state targetUrl createdAt }
    }
  } } } } }
}";

/// One decoded answer: the default branch plus the candidate PRs of every
/// head, in query order.
#[derive(Debug, Clone, Default)]
pub(super) struct BatchAnswer {
    pub default_branch: Option<String>,
    pub heads: Vec<Vec<GqlPr>>,
}

/// Decode `gh api graphql` output for a query of `heads` aliases.
pub(super) fn parse_batch(raw: &str, heads: usize) -> Result<BatchAnswer, String> {
    #[derive(Deserialize)]
    struct Response {
        data: Option<Data>,
    }
    #[derive(Deserialize)]
    struct Data {
        repository: Option<serde_json::Map<String, serde_json::Value>>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Connection {
        #[serde(deserialize_with = "nodes")]
        nodes: Vec<GqlPr>,
    }

    let response: Response =
        serde_json::from_str(raw).map_err(|e| format!("pull request query: bad JSON: {e}"))?;
    let mut repo = response
        .data
        .and_then(|d| d.repository)
        .ok_or_else(|| "pull request query: repository not visible".to_string())?;
    let default_branch = repo
        .remove("defaultBranchRef")
        .and_then(|v| v.get("name").and_then(|n| n.as_str()).map(str::to_string));
    let heads = (0..heads)
        .map(|i| {
            let value = repo
                .remove(&format!("h{i}"))
                .ok_or_else(|| format!("pull request query: answer for h{i} missing"))?;
            serde_json::from_value::<Option<Connection>>(value)
                .map(|c| c.unwrap_or_default().nodes)
                .map_err(|e| format!("pull request query: h{i}: {e}"))
        })
        .collect::<Result<_, _>>()?;
    Ok(BatchAnswer {
        default_branch,
        heads,
    })
}

/// gh's pick among `candidates` (newest first) for local branch `head`: open
/// before merged/closed, same-repo only, into `base` when set, and on the
/// default branch only an open one.
pub(super) fn select_pr(
    mut candidates: Vec<GqlPr>,
    head: &str,
    base: Option<&str>,
    default_branch: Option<&str>,
) -> Option<GqlPr> {
    // Stable: the newest open PR first, then the newest of the rest.
    candidates.sort_by_key(|pr| pr.state != "OPEN");
    candidates.into_iter().find(|pr| {
        !pr.is_cross_repository
            && pr.head_ref_name == head
            && base.is_none_or(|b| pr.base_ref_name == b)
            && (pr.state == "OPEN" || default_branch != Some(head))
    })
}

/* ---------- GraphQL shapes ---------- */

/// A `PullRequest` as the batched query returns it. GraphQL nests and nulls
/// where gh's `--json` flattens and empties; [`GqlPr::into_raw`] converts.
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct GqlPr {
    pub number: u64,
    #[serde(deserialize_with = "null_string")]
    pub title: String,
    #[serde(deserialize_with = "null_string")]
    pub url: String,
    #[serde(deserialize_with = "null_string")]
    pub state: String,
    pub is_draft: bool,
    pub author: Option<GqlActor>,
    #[serde(deserialize_with = "null_string")]
    pub base_ref_name: String,
    #[serde(deserialize_with = "null_string")]
    pub head_ref_name: String,
    #[serde(deserialize_with = "null_string")]
    pub head_ref_oid: String,
    pub is_cross_repository: bool,
    #[serde(deserialize_with = "null_string")]
    pub review_decision: String,
    #[serde(deserialize_with = "null_string")]
    pub mergeable: String,
    #[serde(deserialize_with = "null_string")]
    pub merge_state_status: String,
    #[serde(deserialize_with = "null_string")]
    pub updated_at: String,
    pub commits: Option<GqlTotal>,
    pub status_check_rollup: Option<GqlLastCommit>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub(super) struct GqlActor {
    #[serde(rename = "__typename", deserialize_with = "null_string")]
    pub typename: String,
    #[serde(deserialize_with = "null_string")]
    pub login: String,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct GqlTotal {
    pub total_count: u64,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub(super) struct GqlLastCommit {
    #[serde(deserialize_with = "nodes")]
    pub nodes: Vec<GqlCommitNode>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub(super) struct GqlCommitNode {
    pub commit: Option<GqlCommit>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct GqlCommit {
    pub status_check_rollup: Option<GqlRollup>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub(super) struct GqlRollup {
    pub contexts: Option<GqlContexts>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct GqlContexts {
    pub page_info: Option<GqlPageInfo>,
    #[serde(deserialize_with = "nodes")]
    pub nodes: Vec<GqlContext>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct GqlPageInfo {
    pub has_next_page: bool,
}

/// A `statusCheckRollup` context: the `CheckRun | StatusContext` union.
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct GqlContext {
    #[serde(rename = "__typename", deserialize_with = "null_string")]
    pub typename: String,
    // CheckRun
    #[serde(deserialize_with = "null_string")]
    pub name: String,
    #[serde(deserialize_with = "null_string")]
    pub status: String,
    #[serde(deserialize_with = "null_string")]
    pub conclusion: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    #[serde(deserialize_with = "null_string")]
    pub details_url: String,
    pub check_suite: Option<GqlCheckSuite>,
    // StatusContext
    #[serde(deserialize_with = "null_string")]
    pub context: String,
    #[serde(deserialize_with = "null_string")]
    pub state: String,
    #[serde(deserialize_with = "null_string")]
    pub target_url: String,
    #[serde(deserialize_with = "null_string")]
    pub created_at: String,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct GqlCheckSuite {
    pub workflow_run: Option<GqlWorkflowRun>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub(super) struct GqlWorkflowRun {
    pub workflow: Option<GqlWorkflow>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub(super) struct GqlWorkflow {
    #[serde(deserialize_with = "null_string")]
    pub name: String,
}

/// A connection's `nodes`: `null`, and `null` items, read as absent.
fn nodes<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<Vec<Option<T>>>::deserialize(d)
        .map(|list| list.unwrap_or_default().into_iter().flatten().collect())
}

impl GqlPr {
    fn contexts(&self) -> Option<&GqlContexts> {
        self.status_check_rollup
            .as_ref()?
            .nodes
            .first()?
            .commit
            .as_ref()?
            .status_check_rollup
            .as_ref()?
            .contexts
            .as_ref()
    }

    /// More checks than one page: only `gh pr view` (which pages) has them all.
    pub(super) fn checks_truncated(&self) -> bool {
        self.contexts()
            .and_then(|c| c.page_info.as_ref())
            .is_some_and(|p| p.has_next_page)
    }

    /// The record gh's `--json` export would have produced for this PR.
    pub(super) fn into_raw(self) -> RawPr {
        let status_check_rollup = self
            .contexts()
            .map(|c| c.nodes.iter().cloned().map(GqlContext::into_raw).collect())
            .unwrap_or_default();
        let author = self.author.map(|a| RawAuthor {
            // gh exports any non-user author (an app, a mannequin) as `app/<login>`.
            login: if a.typename.is_empty() || a.typename == "User" {
                a.login
            } else {
                format!("app/{}", a.login)
            },
        });
        let commit_count = self
            .commits
            .map_or(0, |c| c.total_count.min(GH_COMMITS_PAGE));
        RawPr {
            number: self.number,
            title: self.title,
            url: self.url,
            state: self.state,
            is_draft: self.is_draft,
            author,
            base_ref_name: self.base_ref_name,
            head_ref_name: self.head_ref_name,
            head_ref_oid: self.head_ref_oid,
            review_decision: self.review_decision,
            mergeable: self.mergeable,
            merge_state_status: self.merge_state_status,
            status_check_rollup,
            commit_count: usize::try_from(commit_count).unwrap_or(usize::MAX),
            updated_at: self.updated_at,
        }
    }

    pub(super) fn into_pull_request(self) -> PullRequest {
        self.into_raw().into_pull_request()
    }
}

impl GqlContext {
    /// gh's flattening of one rollup context. A `CheckRun` keeps its
    /// timestamps (zero time when unset) and workflow name; anything else is
    /// exported like a `StatusContext`, whose `startedAt` is its `createdAt`
    /// and whose description gh leaves out.
    fn into_raw(self) -> RawCheck {
        if self.typename == "CheckRun" {
            RawCheck {
                typename: self.typename,
                name: self.name,
                status: self.status,
                conclusion: self.conclusion,
                details_url: self.details_url,
                workflow_name: self
                    .check_suite
                    .and_then(|s| s.workflow_run)
                    .and_then(|r| r.workflow)
                    .map(|w| w.name)
                    .unwrap_or_default(),
                started_at: self.started_at.unwrap_or_else(|| GH_ZERO_TIME.to_string()),
                completed_at: self
                    .completed_at
                    .unwrap_or_else(|| GH_ZERO_TIME.to_string()),
                ..RawCheck::default()
            }
        } else {
            RawCheck {
                typename: self.typename,
                context: self.context,
                state: self.state,
                target_url: self.target_url,
                started_at: self.created_at,
                ..RawCheck::default()
            }
        }
    }
}
