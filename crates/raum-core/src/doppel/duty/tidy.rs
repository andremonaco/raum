//! tidy: a recurring pass over what has piled up (plan 60 §3.3). Code finds
//! first: git (merged branches, old worktrees, the developer's own forgotten
//! TODOs) and the dead-code tools the project already has (`cargo machete`,
//! the project's own `tsc`, `vulture`, `staticcheck`). The model only judges
//! the code findings, in one tool-less run that sees nothing but what raum
//! quoted; branches and worktrees are listed by code and never judged.
//!
//! Its subject is `tidy:<due date>`, its rung upkeep: it never preempts
//! anything above it, and pacing silences it first. A pass is due every 14
//! days while the developer works on the project, every 30 days while it is
//! deployed or has a commitment, never while it is parked; the first comes 7
//! days after doppel first saw the project, once it was studied.
//!
//! The pure parts live here: when a pass is due, the parsers of every finder,
//! which findings count, the judge's prompt and the checks on its answer, the
//! line the developer reads and what a cleanup card asks for. The runners are
//! in `commands/doppel/duties/tidy.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::work::{ASK_STEP, StepJob, clip, new_duty};
use super::{
    ACTION_DROP, Actor, DAY_MS, Duty, DutyKind, DutyState, Evidence, EvidenceSource, NewDuty, Tell,
    one_line,
};
use crate::doppel::logs::sha8;
use crate::doppel::origin::Origin;
use crate::doppel::secrets::{is_secret_path, redact_text};
use crate::usage::time::local_day_label;

/// A pass while the developer works on the project.
pub const EVERY_ACTIVE_MS: u64 = 14 * DAY_MS;
/// A pass while it is deployed or has a commitment.
pub const EVERY_DEPLOYED_MS: u64 = 30 * DAY_MS;
/// Work this recent makes the project active.
pub const ACTIVE_WITHIN_MS: u64 = 14 * DAY_MS;
/// The first pass, after doppel first saw the project.
pub const FIRST_AFTER_MS: u64 = 7 * DAY_MS;
/// Findings one judge sees, and how much text they may take.
pub const MAX_JUDGED: usize = 40;
pub const MAX_FINDINGS_CHARS: usize = 30_000;
/// Lines shown above and below a finding.
pub const EXCERPT_RADIUS: usize = 6;
/// Findings kept per tool.
pub const TOOL_CAP: usize = 60;
/// `git grep` hits and files read for TODOs, and the TODOs kept.
pub const TODO_HITS_CAP: usize = 500;
pub const TODO_FILES_CAP: usize = 40;
pub const TODOS_KEPT: usize = 20;
/// A TODO counts when it is this old, and not older.
pub const TODO_MIN_AGE_MS: u64 = 30 * DAY_MS;
pub const TODO_MAX_AGE_MS: u64 = 180 * DAY_MS;
/// Findings judged worth keeping are remembered this long, at most this
/// many.
pub const KEPT_FOR_MS: u64 = 180 * DAY_MS;
pub const KEPT_MAX: usize = 300;
/// A worktree counts as old when its last commit is this old and no raum
/// session used it for [`WORKTREE_SESSION_MS`].
pub const WORKTREE_OLD_MS: u64 = 14 * DAY_MS;
pub const WORKTREE_SESSION_MS: u64 = 7 * DAY_MS;
/// Cleanups one pass proposes.
pub const MAX_PROPOSALS: usize = 3;
const MAX_TITLE_CHARS: usize = 70;
const MAX_REASON_CHARS: usize = 300;
const MAX_WHAT_CHARS: usize = 160;

/// tidy's own ⋯ entries. `cleanup` takes the proposal's index as its
/// argument.
pub const ACTION_CLEANUP: &str = "cleanup";
pub const ACTION_DELETE_BRANCHES: &str = "delete_branches";
pub const ACTION_SHOW_FINDINGS: &str = "show_findings";

/// Opened and waiting for code to collect the findings.
pub const STEP_COLLECT: &str = "collect";
/// Judged (or nothing to judge); what it found waits for the developer.
pub const STEP_JUDGED: &str = "judged";

/// What `tsc --noUnusedLocals --noUnusedParameters` says about unused code.
const TS_UNUSED: &[&str] = &[
    "TS6133", "TS6138", "TS6192", "TS6196", "TS6198", "TS6199", "TS6205",
];

// ---- when a pass is due --------------------------------------------------

/// What decides when the next pass is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cadence {
    /// The project was studied (`Understanding::ready`).
    pub ready: bool,
    /// When doppel first saw the project for tidying.
    pub first_seen_ms: u64,
    /// When the last pass was due; 0 before the first.
    pub last_pass_ms: u64,
    /// The developer's newest turn, commit or session.
    pub last_work_ms: u64,
    /// The project is deployed, or the owner confirmed a commitment.
    pub deployed_or_committed: bool,
}

/// When the next pass is due, or `None`: not studied yet, or parked (no
/// work in the last 14 days, not deployed, no commitment).
#[must_use]
pub fn tidy_due(c: &Cadence, now_ms: u64) -> Option<u64> {
    if !c.ready || c.first_seen_ms == 0 {
        return None;
    }
    let active = c.last_work_ms > 0 && now_ms.saturating_sub(c.last_work_ms) <= ACTIVE_WITHIN_MS;
    let every = if active {
        EVERY_ACTIVE_MS
    } else if c.deployed_or_committed {
        EVERY_DEPLOYED_MS
    } else {
        return None;
    };
    Some(if c.last_pass_ms == 0 {
        c.first_seen_ms + FIRST_AFTER_MS
    } else {
        c.last_pass_ms + every
    })
}

/// The subject of the pass due at `due_ms`: `tidy:2026-12-04`.
#[must_use]
pub fn subject(due_ms: u64) -> String {
    format!(
        "tidy:{}",
        local_day_label(i64::try_from(due_ms).unwrap_or(i64::MAX), 0)
    )
}

// ---- findings ------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    #[default]
    UnusedDependency,
    UnusedCode,
    Todo,
}

/// One thing a tool or git found in the code. Its id does not depend on the
/// line, so a moved line keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Finding {
    pub id: String,
    pub kind: FindingKind,
    /// `cargo machete`, `tsc`, `vulture`, `staticcheck`, `git`.
    pub tool: String,
    /// Relative to the project root.
    pub path: String,
    /// 0 when the tool gives none.
    pub line: usize,
    pub symbol: String,
    /// One line for the developer and the judge, redacted.
    pub what: String,
}

impl Finding {
    #[must_use]
    pub fn new(
        kind: FindingKind,
        tool: &str,
        path: &str,
        line: usize,
        symbol: &str,
        what: &str,
    ) -> Self {
        Self {
            id: finding_id(tool, path, symbol),
            kind,
            tool: tool.to_string(),
            path: path.to_string(),
            line,
            symbol: symbol.to_string(),
            what: clip(&one_line(&redact_text(what)), MAX_WHAT_CHARS),
        }
    }

    /// `path:line`, or the path alone when the line is unknown.
    #[must_use]
    pub fn place(&self) -> String {
        if self.line > 0 {
            format!("{}:{}", self.path, self.line)
        } else {
            self.path.clone()
        }
    }
}

/// `sha8(tool|path|symbol)`.
#[must_use]
pub fn finding_id(tool: &str, path: &str, symbol: &str) -> String {
    sha8(&format!("{tool}|{path}|{symbol}"))
}

/// A path a finder printed, relative to the project: `./` dropped, joined
/// to the folder the tool ran in. `None` for anything that leaves the
/// project or is a credential file.
fn project_path(dir: &str, path: &str) -> Option<String> {
    let path = path.trim().trim_start_matches("./");
    let joined = if dir.is_empty() {
        path.to_string()
    } else {
        format!("{}/{path}", dir.trim_end_matches('/'))
    };
    let ok = !joined.is_empty()
        && !joined.starts_with('/')
        && !joined
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == "..")
        && !is_secret_path(std::path::Path::new(&joined));
    ok.then_some(joined)
}

/// The first name in single quotes: `'foo' is declared …` → `foo`.
fn quoted(text: &str) -> Option<&str> {
    let start = text.find('\'')? + 1;
    let len = text[start..].find('\'')?;
    Some(&text[start..start + len]).filter(|s| !s.is_empty())
}

/// `cargo machete` output: a `name -- ./path/Cargo.toml:` header, then one
/// tab-indented unused dependency per line.
#[must_use]
pub fn parse_machete(out: &str) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut current: Option<(String, String)> = None;
    for line in out.lines() {
        if let Some(dep) = line.strip_prefix('\t') {
            let dep = dep.trim();
            if let Some((krate, path)) = &current
                && !dep.is_empty()
                && dep.chars().all(|c| c.is_alphanumeric() || "-_".contains(c))
            {
                found.push(Finding::new(
                    FindingKind::UnusedDependency,
                    "cargo machete",
                    path,
                    0,
                    dep,
                    &format!("unused dependency `{dep}` of {krate}"),
                ));
            }
            continue;
        }
        current = line
            .trim_end()
            .strip_suffix(':')
            .and_then(|l| l.split_once(" -- "))
            .and_then(|(krate, path)| Some((krate.trim().to_string(), project_path("", path)?)));
    }
    found.truncate(TOOL_CAP);
    found
}

/// `tsc --pretty false` output from the folder `dir`:
/// `src/a.ts(12,5): error TS6133: 'x' is declared but its value is never
/// read.` Only the unused-code codes count.
#[must_use]
pub fn parse_tsc(out: &str, dir: &str) -> Vec<Finding> {
    let mut found = Vec::new();
    for line in out.lines() {
        let Some((at, rest)) = line.split_once("): error ") else {
            continue;
        };
        let Some((code, msg)) = rest.split_once(": ") else {
            continue;
        };
        if !TS_UNUSED.contains(&code.trim()) {
            continue;
        }
        let Some((file, pos)) = at.rsplit_once('(') else {
            continue;
        };
        let line_no = pos
            .split(',')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        let Some(path) = project_path(dir, file) else {
            continue;
        };
        let symbol = quoted(msg).unwrap_or(msg);
        found.push(Finding::new(
            FindingKind::UnusedCode,
            "tsc",
            &path,
            line_no,
            symbol,
            msg,
        ));
    }
    found.truncate(TOOL_CAP);
    found
}

/// `vulture` output: `app/x.py:12: unused function 'foo' (60% confidence)`.
#[must_use]
pub fn parse_vulture(out: &str) -> Vec<Finding> {
    let mut found = Vec::new();
    for line in out.lines() {
        let mut parts = line.splitn(3, ':');
        let (Some(file), Some(n), Some(msg)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let (Ok(line_no), Some(path)) = (n.trim().parse::<usize>(), project_path("", file)) else {
            continue;
        };
        let msg = msg.trim();
        let msg = msg.rsplit_once(" (").map_or(msg, |(m, _)| m);
        let Some(symbol) = quoted(msg) else {
            continue;
        };
        found.push(Finding::new(
            FindingKind::UnusedCode,
            "vulture",
            &path,
            line_no,
            symbol,
            msg,
        ));
    }
    found.truncate(TOOL_CAP);
    found
}

/// `staticcheck -checks U1000 -f text` output:
/// `pkg/x.go:12:6: func foo is unused (U1000)`.
#[must_use]
pub fn parse_staticcheck(out: &str) -> Vec<Finding> {
    let mut found = Vec::new();
    for line in out.lines() {
        let Some(msg_end) = line.strip_suffix(" (U1000)") else {
            continue;
        };
        let mut parts = msg_end.splitn(4, ':');
        let (Some(file), Some(n), Some(_col), Some(msg)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Ok(line_no), Some(path)) = (n.trim().parse::<usize>(), project_path("", file)) else {
            continue;
        };
        let msg = msg.trim();
        let Some(symbol) = msg
            .strip_suffix(" is unused")
            .and_then(|m| m.split_whitespace().last())
        else {
            continue;
        };
        found.push(Finding::new(
            FindingKind::UnusedCode,
            "staticcheck",
            &path,
            line_no,
            symbol,
            msg,
        ));
    }
    found.truncate(TOOL_CAP);
    found
}

/// One `git grep -n` hit: path, line, text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepHit {
    pub path: String,
    pub line: usize,
    pub text: String,
}

/// `git grep -n` output, at most [`TODO_HITS_CAP`] hits in
/// [`TODO_FILES_CAP`] files; credential files skipped.
#[must_use]
pub fn parse_grep(out: &str) -> Vec<GrepHit> {
    let mut hits = Vec::new();
    let mut files: BTreeSet<String> = BTreeSet::new();
    for line in out.lines() {
        let mut parts = line.splitn(3, ':');
        let (Some(file), Some(n), Some(text)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let (Ok(line_no), Some(path)) = (n.parse::<usize>(), project_path("", file)) else {
            continue;
        };
        if !files.contains(&path) {
            if files.len() >= TODO_FILES_CAP {
                continue;
            }
            files.insert(path.clone());
        }
        hits.push(GrepHit {
            path,
            line: line_no,
            text: text.to_string(),
        });
        if hits.len() >= TODO_HITS_CAP {
            break;
        }
    }
    hits
}

/// Who wrote a line, by `git blame --line-porcelain`: final line → (author
/// e-mail without its brackets, when it was written).
#[must_use]
pub fn parse_blame(porcelain: &str) -> BTreeMap<usize, (String, u64)> {
    let mut by_line = BTreeMap::new();
    let mut line_no = 0usize;
    let mut mail = String::new();
    let mut at = 0u64;
    for line in porcelain.lines() {
        if line.starts_with('\t') {
            if line_no > 0 {
                by_line.insert(line_no, (mail.clone(), at));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("author-mail ") {
            mail = rest.trim().trim_matches(['<', '>']).to_lowercase();
        } else if let Some(rest) = line.strip_prefix("author-time ") {
            at = rest.trim().parse::<u64>().unwrap_or(0) * 1000;
        } else {
            let mut words = line.split_whitespace();
            let sha = words.next().unwrap_or_default();
            if sha.len() >= 40 && sha.chars().all(|c| c.is_ascii_hexdigit()) {
                words.next();
                line_no = words.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            }
        }
    }
    by_line
}

/// The TODO's own words, from its marker on: what keeps its identity when
/// the line moves.
fn todo_words(text: &str) -> String {
    let at = ["TODO", "FIXME", "XXX", "HACK"]
        .iter()
        .filter_map(|m| text.find(m))
        .min()
        .unwrap_or(0);
    clip(&one_line(&text[at..]), 120)
}

/// The developer's own TODOs written 30 to 180 days ago, the oldest first,
/// at most [`TODOS_KEPT`]. `blames`: per path, [`parse_blame`]'s answer;
/// `email`: `git config user.email`.
#[must_use]
pub fn todo_findings(
    hits: &[GrepHit],
    blames: &BTreeMap<String, BTreeMap<usize, (String, u64)>>,
    email: &str,
    now_ms: u64,
) -> Vec<Finding> {
    let email = email.trim().to_lowercase();
    if email.is_empty() {
        return Vec::new();
    }
    let mut kept: Vec<(u64, Finding)> = hits
        .iter()
        .filter_map(|h| {
            let (mail, at) = blames.get(&h.path)?.get(&h.line)?;
            let age = now_ms.saturating_sub(*at);
            if *mail != email || *at == 0 || !(TODO_MIN_AGE_MS..=TODO_MAX_AGE_MS).contains(&age) {
                return None;
            }
            let words = todo_words(&h.text);
            let what = format!("{words} (yours, {} days old)", age / DAY_MS);
            Some((
                *at,
                Finding::new(FindingKind::Todo, "git", &h.path, h.line, &words, &what),
            ))
        })
        .collect();
    kept.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.id.cmp(&b.1.id)));
    kept.dedup_by(|a, b| a.1.id == b.1.id);
    kept.into_iter().take(TODOS_KEPT).map(|(_, f)| f).collect()
}

// ---- branches and worktrees ------------------------------------------------

/// A local branch: `git for-each-ref refs/heads --format='%(refname:short)
/// %(objectname) %(committerdate:unix)'`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRef {
    pub name: String,
    pub oid: String,
    pub committed_ms: u64,
}

#[must_use]
pub fn parse_refs(out: &str) -> Vec<BranchRef> {
    out.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let (name, oid) = (w.next()?, w.next()?);
            let at = w.next().and_then(|t| t.parse::<u64>().ok()).unwrap_or(0);
            branch_ok(name).then(|| BranchRef {
                name: name.to_string(),
                oid: oid.to_string(),
                committed_ms: at * 1000,
            })
        })
        .collect()
}

/// A branch name raum may pass to git: no option, no odd characters.
#[must_use]
pub fn branch_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./+@".contains(c))
}

/// A merged pull request: `gh pr list --state merged --json
/// headRefName,headRefOid,number`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPr {
    pub head_ref: String,
    pub head_oid: String,
    pub number: u64,
}

#[must_use]
pub fn parse_merged_prs(json: &Value) -> Vec<MergedPr> {
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            Some(MergedPr {
                head_ref: p.get("headRefName")?.as_str()?.to_string(),
                head_oid: p.get("headRefOid")?.as_str()?.to_string(),
                number: p.get("number")?.as_u64()?,
            })
        })
        .collect()
}

/// One entry of `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorktreeRow {
    pub path: String,
    pub head: String,
    /// `None` when detached.
    pub branch: Option<String>,
    pub prunable: bool,
    pub bare: bool,
}

#[must_use]
pub fn parse_worktrees(porcelain: &str) -> Vec<WorktreeRow> {
    let mut rows = Vec::new();
    let mut row: Option<WorktreeRow> = None;
    for line in porcelain.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            rows.extend(row.take());
            row = Some(WorktreeRow {
                path: path.to_string(),
                ..WorktreeRow::default()
            });
            continue;
        }
        let Some(r) = row.as_mut() else { continue };
        if let Some(head) = line.strip_prefix("HEAD ") {
            r.head = head.to_string();
        } else if let Some(branch) = line.strip_prefix("branch ") {
            r.branch = Some(branch.trim_start_matches("refs/heads/").to_string());
        } else if line.starts_with("prunable") {
            r.prunable = true;
        } else if line == "bare" {
            r.bare = true;
        }
    }
    rows.extend(row);
    rows
}

/// A local branch that is merged and nobody works on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MergedBranch {
    pub name: String,
    /// Its tip when it was found; deleting it is refused once it moved.
    pub tip: String,
    /// Squash-merged by this pull request (its head was this tip); `None`:
    /// merged into the default branch as git sees it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
}

/// The branches that can go: merged into `default` as git sees it, or
/// squash-merged by a pull request whose head is exactly the branch's tip.
/// Never the default branch, nor one in `busy` (checked out in a worktree,
/// or a raum session works on it).
#[must_use]
pub fn merged_branches(
    refs: &[BranchRef],
    merged_by_git: &[String],
    prs: &[MergedPr],
    default: &str,
    busy: &BTreeSet<String>,
) -> Vec<MergedBranch> {
    refs.iter()
        .filter(|r| r.name != default && !busy.contains(&r.name))
        .filter_map(|r| {
            if merged_by_git.contains(&r.name) {
                return Some(MergedBranch {
                    name: r.name.clone(),
                    tip: r.oid.clone(),
                    pr: None,
                });
            }
            prs.iter()
                .find(|p| p.head_ref == r.name && p.head_oid == r.oid)
                .map(|p| MergedBranch {
                    name: r.name.clone(),
                    tip: r.oid.clone(),
                    pr: Some(p.number),
                })
        })
        .collect()
}

/// A linked worktree that can go: listed only (raum's worktree dialog
/// removes it and guards its sessions).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OldWorktree {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// What code read about one linked worktree.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorktreeFacts {
    pub row: WorktreeRow,
    /// `git status --porcelain` printed nothing.
    pub clean: bool,
    /// Its branch is merged, or no longer exists.
    pub merged_or_gone: bool,
    /// A raum session used it in the last [`WORKTREE_SESSION_MS`].
    pub session_recent: bool,
    pub last_commit_ms: u64,
}

/// Old worktrees: merged or gone (or prunable), clean, no raum session for
/// a week, last commit two weeks ago or more.
#[must_use]
pub fn old_worktrees(facts: &[WorktreeFacts], now_ms: u64) -> Vec<OldWorktree> {
    facts
        .iter()
        .filter(|f| !f.row.bare && !f.session_recent)
        .filter(|f| {
            f.row.prunable
                || (f.merged_or_gone
                    && f.clean
                    && f.last_commit_ms > 0
                    && now_ms.saturating_sub(f.last_commit_ms) >= WORKTREE_OLD_MS)
        })
        .map(|f| OldWorktree {
            path: f.row.path.clone(),
            branch: f.row.branch.clone(),
        })
        .collect()
}

// ---- the pass --------------------------------------------------------------

/// One judgement of the judge.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Verdict {
    pub id: String,
    /// `remove`, `keep` or `unsure`.
    pub verdict: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One small cleanup the judge proposes: a card on a click.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Proposal {
    pub title: String,
    pub findings: Vec<String>,
}

/// What a tidy pass remembers, on `Duty.detail`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidyDetail {
    pub due_ms: u64,
    pub collected_ms: u64,
    /// The code findings the judge is shown (never branches or worktrees).
    pub findings: Vec<Finding>,
    pub branches: Vec<MergedBranch>,
    pub worktrees: Vec<OldWorktree>,
    /// The tools that ran, and the languages no tool checked (with why).
    pub checked: Vec<String>,
    pub not_checked: Vec<String>,
    pub verdicts: Vec<Verdict>,
    pub proposals: Vec<Proposal>,
}

impl TidyDetail {
    #[must_use]
    pub fn of(duty: &Duty) -> Self {
        serde_json::from_value(duty.detail.clone()).unwrap_or_default()
    }

    fn write(&self, duty: &mut Duty) {
        duty.detail = serde_json::to_value(self).unwrap_or(Value::Null);
    }
}

/// A new pass, due at `due_ms`, waiting for code to collect.
#[must_use]
pub fn opens(due_ms: u64, now_ms: u64) -> Option<NewDuty> {
    let mut new = new_duty(DutyKind::Tidy, &subject(due_ms), "Tidy pass", now_ms)?;
    new.state = DutyState::Waiting;
    new.step = STEP_COLLECT.to_string();
    new.result = Some("Collecting what the project's tools and git find.".to_string());
    new.detail = serde_json::to_value(TidyDetail {
        due_ms,
        ..TidyDetail::default()
    })
    .unwrap_or(Value::Null);
    Some(new)
}

/// What code collected for one pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Collected {
    pub findings: Vec<Finding>,
    pub branches: Vec<MergedBranch>,
    pub worktrees: Vec<OldWorktree>,
    pub checked: Vec<String>,
    pub not_checked: Vec<String>,
}

/// Take what code collected onto the pass. Findings judged worth keeping
/// before (`kept`) and those an open cleanup card already covers
/// (`in_cards`) are left out; at most [`MAX_JUDGED`] go to the judge. With
/// findings the pass waits for its step; without, it is settled now (or
/// waits for the developer when branches or worktrees can go). Returns
/// whether the developer is told.
pub fn collected(
    duty: &mut Duty,
    c: Collected,
    kept: &BTreeMap<String, u64>,
    in_cards: &BTreeSet<String>,
    now_ms: u64,
) -> bool {
    let mut detail = TidyDetail::of(duty);
    let mut seen: BTreeSet<String> = BTreeSet::new();
    detail.findings = c
        .findings
        .into_iter()
        .filter(|f| !kept.contains_key(&f.id) && !in_cards.contains(&f.id))
        .filter(|f| seen.insert(f.id.clone()))
        .take(MAX_JUDGED)
        .collect();
    detail.branches = c.branches;
    detail.worktrees = c.worktrees;
    detail.checked = c.checked;
    detail.not_checked = c.not_checked;
    detail.collected_ms = now_ms;
    detail.verdicts.clear();
    detail.proposals.clear();
    duty.retry_at_ms = None;
    duty.evidence.push(Evidence {
        source: EvidenceSource::Code,
        at_ms: now_ms,
        text: format!(
            "Found {} in the code, {} merged branches, {} old worktrees.",
            detail.findings.len(),
            detail.branches.len(),
            detail.worktrees.len()
        ),
        ..Evidence::default()
    });
    let judge = !detail.findings.is_empty();
    detail.write(duty);
    if judge {
        duty.state = DutyState::Open;
        duty.next_actor = Actor::Doppel;
        duty.step = ASK_STEP.to_string();
        duty.result = Some(format!(
            "Found {} things to look at; judging them next.",
            detail.findings.len()
        ));
        return false;
    }
    settle_judged(duty, &detail);
    true
}

/// After judging (or with nothing to judge): waits for the developer while
/// a cleanup, a branch or a worktree is on offer, else done.
fn settle_judged(duty: &mut Duty, detail: &TidyDetail) {
    duty.step = STEP_JUDGED.to_string();
    duty.result = Some(line(detail));
    duty.retry_at_ms = None;
    if detail.proposals.is_empty() && detail.branches.is_empty() && detail.worktrees.is_empty() {
        duty.state = DutyState::Done;
    } else {
        duty.state = DutyState::Waiting;
        duty.next_actor = Actor::Developer;
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The pass's line: `Tidy pass: 2 cleanups ready: Remove unused
/// serde_yaml; Delete 3 dead parse helpers. 4 merged branches and 1 old
/// worktree can go. Checked cargo machete, tsc, git; not checked: Python
/// (no vulture).`
#[must_use]
pub fn line(d: &TidyDetail) -> String {
    let mut out = if d.proposals.is_empty() {
        "Tidy pass: nothing to clean up in the code.".to_string()
    } else {
        let titles: Vec<&str> = d.proposals.iter().map(|p| p.title.as_str()).collect();
        format!(
            "Tidy pass: {} ready: {}.",
            count(d.proposals.len(), "cleanup", "cleanups"),
            titles.join("; ").trim_end_matches('.')
        )
    };
    let mut can_go: Vec<String> = Vec::new();
    if !d.branches.is_empty() {
        can_go.push(count(d.branches.len(), "merged branch", "merged branches"));
    }
    if !d.worktrees.is_empty() {
        can_go.push(count(d.worktrees.len(), "old worktree", "old worktrees"));
    }
    if !can_go.is_empty() {
        let _ = write!(out, " {} can go.", can_go.join(" and "));
    }
    if !d.checked.is_empty() {
        let _ = write!(out, " Checked {}", d.checked.join(", "));
        if d.not_checked.is_empty() {
            out.push('.');
        } else {
            let _ = write!(out, "; not checked: {}.", d.not_checked.join(", "));
        }
    } else if !d.not_checked.is_empty() {
        let _ = write!(out, " Not checked: {}.", d.not_checked.join(", "));
    }
    out
}

/// The developer switched tidying off: the pass is no longer owed.
pub fn drop_muted(duty: &mut Duty) {
    duty.state = DutyState::Dropped;
    duty.retry_at_ms = None;
    duty.result = Some("You switched tidying off.".to_string());
}

/// The next pass is due: the last one is settled as it stands (one never
/// judged says so).
pub fn replaced(duty: &mut Duty) {
    duty.state = DutyState::Done;
    duty.retry_at_ms = None;
    if duty.step != STEP_JUDGED {
        duty.result = Some("Tidy pass: replaced by the next pass before it was judged.".into());
    }
}

#[must_use]
pub fn tell(duty: &Duty) -> Tell {
    Tell {
        duty_id: duty.id.clone(),
        item_id: duty.item_id.clone(),
        text: duty
            .result
            .clone()
            .unwrap_or_else(|| super::work::line(duty)),
        urgent: false,
    }
}

// ---- the judge ---------------------------------------------------------------

/// What the judge is shown: per finding id its excerpt (read by raum,
/// redacted, credential files skipped), and the ids listed, in order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TidyMaterial {
    pub excerpts: BTreeMap<String, String>,
    /// Exactly the findings the prompt lists; the answer must judge each
    /// once.
    pub ids: Vec<String>,
}

/// An excerpt of `text` around `line` (1-based), ±[`EXCERPT_RADIUS`],
/// numbered and redacted. With no line, the first line naming `symbol`.
#[must_use]
pub fn excerpt(text: &str, line: usize, symbol: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let at = if line > 0 {
        line
    } else {
        1 + lines.iter().position(|l| {
            let t = l.trim_start();
            t.starts_with(symbol) && t[symbol.len()..].trim_start().starts_with(['=', '.', '{'])
        })?
    };
    if at == 0 || at > lines.len() {
        return None;
    }
    let from = at.saturating_sub(EXCERPT_RADIUS).max(1);
    let to = (at + EXCERPT_RADIUS).min(lines.len());
    let mut out = String::new();
    for (n, l) in lines.iter().enumerate().take(to).skip(from - 1) {
        let _ = writeln!(out, "{:>5}  {}", n + 1, clip(l, 200));
    }
    Some(redact_text(&out))
}

/// The ids of the findings the prompt lists: in order, while their text
/// fits [`MAX_FINDINGS_CHARS`].
#[must_use]
pub fn listed(detail: &TidyDetail, excerpts: &BTreeMap<String, String>) -> Vec<String> {
    let mut used = 0usize;
    let mut ids = Vec::new();
    for f in &detail.findings {
        let size = finding_block(f, excerpts.get(&f.id)).len();
        if used + size > MAX_FINDINGS_CHARS && !ids.is_empty() {
            break;
        }
        used += size;
        ids.push(f.id.clone());
    }
    ids
}

fn finding_block(f: &Finding, excerpt: Option<&String>) -> String {
    format!(
        "[{}] {} — {} ({})\n{}",
        f.id,
        f.what,
        f.place(),
        f.tool,
        excerpt.map_or("(no excerpt)\n", String::as_str)
    )
}

/// The judge (`build_tidy_prompt`, plan 60 §3.6): tool-less, it sees only
/// the findings and raum's excerpts.
#[must_use]
pub fn job(duty: &Duty, this_run: &str, material: &TidyMaterial) -> StepJob {
    let detail = TidyDetail::of(duty);
    let mut p = String::with_capacity(8 * 1024);
    p.push_str(this_run);
    p.push_str(
        "\n# The task\nJudge the findings below. This project's own tools and its git history \
         found them; you do not\nlook for more, and you cannot open files: everything there is \
         to see is quoted here.\n\nFor EVERY finding give one verdict:\n- `remove`: safe to \
         delete or clean up as it is.\n- `keep`: used in a way the tool cannot see, public API, \
         or intentional; say why in `reason`.\n- `unsure`: you cannot tell from what is \
         quoted.\nThen group `remove` findings into at most 3 proposals, each one small pull \
         request a coding agent\ncould make: a `title` (imperative, under 70 characters) and \
         the finding ids it covers. Fewer is\nfine; none is fine.\n\n# Findings\n",
    );
    for id in &material.ids {
        if let Some(f) = detail.findings.iter().find(|f| &f.id == id) {
            p.push_str(&finding_block(f, material.excerpts.get(id)));
        }
    }
    StepJob {
        prompt: p,
        schema: schema(),
        tool_less: true,
    }
}

/// The judge's answer (`tidy_schema`).
#[must_use]
pub fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["verdicts", "proposals"],
        "properties": {
            "verdicts": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["id", "verdict", "reason"],
                    "properties": {
                        "id": { "type": "string" },
                        "verdict": { "type": "string", "enum": ["remove", "keep", "unsure"] },
                        "reason": { "type": ["string", "null"] },
                    },
                },
            },
            "proposals": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["title", "findings"],
                    "properties": {
                        "title": { "type": "string" },
                        "findings": { "type": "array", "items": { "type": "string" } },
                    },
                },
            },
        },
    })
}

/// The judge's answer, checked: every listed finding judged exactly once,
/// and proposals only of findings judged `remove`.
fn check_answer(answer: &Value, ids: &[String]) -> Result<(Vec<Verdict>, Vec<Proposal>), String> {
    let mut verdicts: Vec<Verdict> = Vec::new();
    for v in answer
        .get("verdicts")
        .and_then(Value::as_array)
        .ok_or("the answer has no verdicts")?
    {
        let id = v
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let verdict = v
            .get("verdict")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if !ids.iter().any(|i| i == id) {
            return Err(format!("the judge named a finding it was not shown ({id})"));
        }
        if verdicts.iter().any(|x| x.id == id) {
            return Err(format!("the judge judged {id} twice"));
        }
        if !["remove", "keep", "unsure"].contains(&verdict) {
            return Err(format!("the judge gave {id} no verdict doppel knows"));
        }
        let reason = v
            .get("reason")
            .and_then(Value::as_str)
            .map(|r| clip(&one_line(&redact_text(r.trim())), MAX_REASON_CHARS))
            .filter(|r| !r.is_empty());
        verdicts.push(Verdict {
            id: id.to_string(),
            verdict: verdict.to_string(),
            reason,
        });
    }
    if verdicts.len() != ids.len() {
        return Err("the judge skipped findings".to_string());
    }
    let removable = |id: &str| verdicts.iter().any(|v| v.id == id && v.verdict == "remove");
    let mut proposals: Vec<Proposal> = Vec::new();
    for p in answer
        .get("proposals")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let mut findings: Vec<String> = Vec::new();
        for f in p
            .get("findings")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
        {
            if !removable(f) {
                return Err(format!(
                    "a proposal covers {f}, which was not judged `remove`"
                ));
            }
            if !findings.iter().any(|x| x == f) {
                findings.push(f.to_string());
            }
        }
        let title = clip(
            &one_line(&redact_text(
                p.get("title").and_then(Value::as_str).unwrap_or_default(),
            )),
            MAX_TITLE_CHARS,
        );
        if findings.is_empty() || title.is_empty() {
            continue;
        }
        proposals.push(Proposal { title, findings });
    }
    proposals.truncate(MAX_PROPOSALS);
    Ok((verdicts, proposals))
}

/// Take the judge's answer. An answer that skips or repeats a finding, or
/// proposes one not judged `remove`, is refused (a failed try); on the
/// pass's last run it blocks the pass instead: "The judge skipped
/// findings". `keep` verdicts are remembered by the runner
/// ([`kept_ids`]), so they are not judged again.
pub fn apply_answer(
    duty: &mut Duty,
    answer: &Value,
    material: &TidyMaterial,
    now_ms: u64,
) -> Result<Vec<Tell>, String> {
    let (verdicts, proposals) = match check_answer(answer, &material.ids) {
        Ok(checked) => checked,
        Err(why) => {
            if duty.run_cap > 0 && duty.runs >= duty.run_cap {
                duty.state = DutyState::Blocked;
                duty.next_actor = Actor::Developer;
                duty.retry_at_ms = None;
                duty.result =
                    Some("Tidy pass: the judge skipped findings; waiting for you.".to_string());
                duty.evidence.push(Evidence {
                    source: EvidenceSource::Code,
                    at_ms: now_ms,
                    text: why,
                    ..Evidence::default()
                });
                return Ok(vec![tell(duty)]);
            }
            return Err(why);
        }
    };
    let mut detail = TidyDetail::of(duty);
    detail.verdicts = verdicts;
    detail.proposals = proposals;
    detail.write(duty);
    duty.origin = Origin::ModelFromProject;
    duty.evidence.push(Evidence {
        source: EvidenceSource::Model,
        at_ms: now_ms,
        text: format!(
            "Judged {} findings; proposed {}.",
            detail.verdicts.len(),
            detail.proposals.len()
        ),
        ..Evidence::default()
    });
    settle_judged(duty, &detail);
    Ok(vec![tell(duty)])
}

/// The findings the judge said to keep.
#[must_use]
pub fn kept_ids(duty: &Duty) -> Vec<String> {
    TidyDetail::of(duty)
        .verdicts
        .into_iter()
        .filter(|v| v.verdict == "keep")
        .map(|v| v.id)
        .collect()
}

/// Remember `ids` as kept at `now_ms`; forget what is older than
/// [`KEPT_FOR_MS`], and keep at most [`KEPT_MAX`], the newest.
pub fn remember_kept(kept: &mut BTreeMap<String, u64>, ids: &[String], now_ms: u64) -> bool {
    let before = kept.clone();
    for id in ids {
        kept.insert(id.clone(), now_ms);
    }
    kept.retain(|_, at| now_ms.saturating_sub(*at) <= KEPT_FOR_MS);
    if kept.len() > KEPT_MAX {
        let mut by_age: Vec<(u64, String)> = kept.iter().map(|(k, v)| (*v, k.clone())).collect();
        by_age.sort();
        for (_, id) in by_age.into_iter().take(kept.len() - KEPT_MAX) {
            kept.remove(&id);
        }
    }
    *kept != before
}

// ---- the developer's clicks ----------------------------------------------------

/// The ⋯ entries of a live pass.
#[must_use]
pub fn actions(duty: &Duty) -> Vec<&'static str> {
    if !duty.state.is_live() {
        return Vec::new();
    }
    let d = TidyDetail::of(duty);
    let mut out = Vec::new();
    if duty.step == STEP_JUDGED {
        if !d.proposals.is_empty() {
            out.push(ACTION_CLEANUP);
        }
        if !d.branches.is_empty() {
            out.push(ACTION_DELETE_BRANCHES);
        }
        if !d.findings.is_empty() || !d.branches.is_empty() || !d.worktrees.is_empty() {
            out.push(ACTION_SHOW_FINDINGS);
        }
    }
    out.push(ACTION_DROP);
    out
}

/// The source key a cleanup card carries for each finding it covers, so a
/// later pass leaves it out while the card is open.
#[must_use]
pub fn card_source(finding_id: &str) -> String {
    format!("tidy:{finding_id}")
}

/// A cleanup card, as a ledger item takes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CleanupCard {
    pub title: String,
    pub why: String,
    /// `path:line` of each finding it covers.
    pub evidence: Vec<String>,
    /// Plan 60 §3.3, exact.
    pub prompt: String,
    /// [`card_source`] of each finding it covers.
    pub sources: Vec<String>,
}

/// The card for proposal `index`. `None` for an index the pass does not
/// have.
#[must_use]
pub fn cleanup_card(duty: &Duty, index: usize) -> Option<CleanupCard> {
    let d = TidyDetail::of(duty);
    let p = d.proposals.get(index)?;
    let covered: Vec<&Finding> = p
        .findings
        .iter()
        .filter_map(|id| d.findings.iter().find(|f| &f.id == id))
        .collect();
    if covered.is_empty() {
        return None;
    }
    let list: Vec<String> = covered
        .iter()
        .map(|f| format!("- {} — {} ({})", f.place(), f.what, f.tool))
        .collect();
    let prompt = format!(
        "Clean up in this project, and only what is listed:\n{}\nRemove each listed item. If one \
         turns out to be used after all, leave it and say so in the pull request. Run the \
         project's checks before you commit.",
        list.join("\n")
    );
    let why = format!(
        "A tidy pass found {} that can go.",
        count(covered.len(), "thing", "things")
    );
    let evidence = covered.iter().map(|f| f.place()).collect();
    let sources = covered.iter().map(|f| card_source(&f.id)).collect();
    Some(CleanupCard {
        title: p.title.clone(),
        why,
        evidence,
        prompt,
        sources,
    })
}

/// What ⋯ Show findings says: every finding with its verdict, then the
/// branches and worktrees.
#[must_use]
pub fn findings_text(duty: &Duty) -> String {
    let d = TidyDetail::of(duty);
    let mut out = String::new();
    for f in &d.findings {
        let verdict = d
            .verdicts
            .iter()
            .find(|v| v.id == f.id)
            .map_or("not judged", |v| v.verdict.as_str());
        let _ = writeln!(out, "{} ({}): {} [{verdict}]", f.place(), f.tool, f.what);
    }
    for b in &d.branches {
        match b.pr {
            Some(n) => {
                let _ = writeln!(out, "branch {} (merged with #{n})", b.name);
            }
            None => {
                let _ = writeln!(out, "branch {} (merged)", b.name);
            }
        }
    }
    for w in &d.worktrees {
        let _ = writeln!(out, "worktree {}", w.path);
    }
    if out.is_empty() {
        "Nothing was found.".to_string()
    } else {
        out.trim_end().to_string()
    }
}

/// Why its step is worth a run: `(the developer's voice, the prompt's)`.
pub(super) fn reason(duty: &Duty) -> (String, String) {
    let n = TidyDetail::of(duty).findings.len();
    let found = count(n, "finding", "findings");
    (
        format!("a tidy pass of this project has {found} to judge"),
        format!("a tidy pass of this project has {found} to judge"),
    )
}

#[cfg(test)]
mod tests;
