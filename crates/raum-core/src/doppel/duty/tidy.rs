//! tidy: a recurring pass over what has piled up (plan 60 §3.3). Code finds
//! first: git (merged branches, old worktrees, the developer's own forgotten
//! TODOs) and the dead-code tools the project already has (`cargo-machete`,
//! the project's own `tsc`, `vulture`, `staticcheck`). What the tools and git
//! flagged goes as they said it, redacted and clipped, to one read-only run
//! in the project, which checks how each thing is used and proposes at most
//! three cleanups with their files; code keeps a cleanup only when every file
//! it names is in the project. Branches and worktrees are listed by code and
//! never shown to the run: a local branch can carry a name someone outside
//! chose (a fork's branch checked out), and a run with tools reads no
//! outside text.
//!
//! Its subject is `tidy:<due date>`, its rung upkeep: it never preempts
//! anything above it, and pacing silences it first. A pass is due every 14
//! days while the developer works on the project, every 30 days while it is
//! deployed or has a commitment, never while it is parked; the first comes 7
//! days after doppel first saw the project, once it was studied.
//!
//! The pure parts live here: when a pass is due, what git's output says,
//! what the run is shown and the checks on its answer, the line the
//! developer reads and what a cleanup card asks for. The runners are in
//! `commands/doppel/duties/tidy.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::work::{ASK_STEP, StepJob, clip, new_duty};
use super::{
    ACTION_DROP, Actor, DAY_MS, Duty, DutyKind, DutyState, Evidence, EvidenceSource, NewDuty, Tell,
    one_line, path_ok,
};
use crate::doppel::logs::sha8;
use crate::doppel::origin::Origin;
use crate::doppel::secrets::redact_text;
use crate::usage::time::local_day_label;

/// A pass while the developer works on the project.
pub const EVERY_ACTIVE_MS: u64 = 14 * DAY_MS;
/// A pass while it is deployed or has a commitment.
pub const EVERY_DEPLOYED_MS: u64 = 30 * DAY_MS;
/// Work this recent makes the project active.
pub const ACTIVE_WITHIN_MS: u64 = 14 * DAY_MS;
/// The first pass, after doppel first saw the project.
pub const FIRST_AFTER_MS: u64 = 7 * DAY_MS;
/// What the run is shown of one tool's output, of all of them, and of one
/// line.
pub const MAX_OUTPUT_CHARS: usize = 6_000;
pub const MAX_FLAGGED_CHARS: usize = 30_000;
const MAX_LINE_CHARS: usize = 300;
/// `git grep` hits and files read for TODOs, and the TODOs kept.
pub const TODO_HITS_CAP: usize = 500;
pub const TODO_FILES_CAP: usize = 40;
pub const TODOS_KEPT: usize = 20;
/// A TODO counts when it is this old, and not older.
pub const TODO_MIN_AGE_MS: u64 = 30 * DAY_MS;
pub const TODO_MAX_AGE_MS: u64 = 180 * DAY_MS;
/// A worktree counts as old when its last commit is this old and no raum
/// session used it for [`WORKTREE_SESSION_MS`].
pub const WORKTREE_OLD_MS: u64 = 14 * DAY_MS;
pub const WORKTREE_SESSION_MS: u64 = 7 * DAY_MS;
/// Cleanups one pass proposes, and files one cleanup names.
pub const MAX_PROPOSALS: usize = 3;
pub const MAX_FILES: usize = 20;
const MAX_TITLE_CHARS: usize = 70;
const MAX_WHAT_CHARS: usize = 300;
/// Lines of each tool's output Show findings lists.
const SHOWN_LINES: usize = 20;

/// tidy's own ⋯ entries. `cleanup` takes the proposal's index as its
/// argument.
pub const ACTION_CLEANUP: &str = "cleanup";
pub const ACTION_DELETE_BRANCHES: &str = "delete_branches";
pub const ACTION_SHOW_FINDINGS: &str = "show_findings";

/// Opened and waiting for code to collect what the tools and git flag.
pub const STEP_COLLECT: &str = "collect";
/// Looked at (or nothing to look at); what it found waits for the developer.
pub const STEP_JUDGED: &str = "judged";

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

// ---- what was flagged ------------------------------------------------------

/// What one tool, or git, flagged: its output as it said it, redacted and
/// clipped by code ([`MAX_OUTPUT_CHARS`], lines at [`MAX_LINE_CHARS`]).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Flagged {
    /// What ran, as the run is told: `cargo-machete --skip-target-dir`.
    pub source: String,
    pub text: String,
}

impl Flagged {
    /// `None` when `output` has no line with text.
    #[must_use]
    pub fn new(source: &str, output: &str) -> Option<Self> {
        let redacted = redact_text(output);
        let lines: Vec<&str> = redacted
            .lines()
            .map(str::trim_end)
            .skip_while(|l| l.trim().is_empty())
            .collect();
        let end = lines.iter().rposition(|l| !l.trim().is_empty())? + 1;
        let mut text = String::new();
        for (i, line) in lines[..end].iter().enumerate() {
            let line = clip(line, MAX_LINE_CHARS);
            if !text.is_empty() && text.len() + line.len() + 1 > MAX_OUTPUT_CHARS {
                let _ = write!(text, "\n… and {} more lines", end - i);
                break;
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&line);
        }
        Some(Self {
            source: source.to_string(),
            text,
        })
    }
}

// ---- the developer's own TODOs ---------------------------------------------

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
        // Nothing that leaves the project, and no credential file.
        let path = file.trim().trim_start_matches("./");
        let (Ok(line_no), true) = (n.parse::<usize>(), path_ok(path)) else {
            continue;
        };
        if !files.contains(path) {
            if files.len() >= TODO_FILES_CAP {
                continue;
            }
            files.insert(path.to_string());
        }
        hits.push(GrepHit {
            path: path.to_string(),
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
/// at most [`TODOS_KEPT`], one line each: `src/a.rs:10: TODO: drop the old
/// parser (yours, 60 days old)`. `blames`: per path, [`parse_blame`]'s
/// answer; `email`: `git config user.email`.
#[must_use]
pub fn todo_lines(
    hits: &[GrepHit],
    blames: &BTreeMap<String, BTreeMap<usize, (String, u64)>>,
    email: &str,
    now_ms: u64,
) -> Vec<String> {
    let email = email.trim().to_lowercase();
    if email.is_empty() {
        return Vec::new();
    }
    let mut kept: Vec<(u64, &str, String, String)> = hits
        .iter()
        .filter_map(|h| {
            let (mail, at) = blames.get(&h.path)?.get(&h.line)?;
            let age = now_ms.saturating_sub(*at);
            if *mail != email || *at == 0 || !(TODO_MIN_AGE_MS..=TODO_MAX_AGE_MS).contains(&age) {
                return None;
            }
            let words = todo_words(&h.text);
            let line = format!(
                "{}:{}: {words} (yours, {} days old)",
                h.path,
                h.line,
                age / DAY_MS
            );
            Some((*at, h.path.as_str(), words, line))
        })
        .collect();
    kept.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)).then(a.2.cmp(&b.2)));
    // The same words twice in one file are one TODO.
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    kept.into_iter()
        .filter(|(_, path, words, _)| seen.insert(((*path).to_string(), words.clone())))
        .take(TODOS_KEPT)
        .map(|(_, _, _, line)| redact_text(&line))
        .collect()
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

/// One small cleanup the run proposes: a card on a click.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Proposal {
    pub title: String,
    /// What to remove, as the run said it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub what: String,
    /// The project files it changes, each one code found.
    pub files: Vec<String>,
}

/// What a tidy pass remembers, on `Duty.detail`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TidyDetail {
    pub due_ms: u64,
    pub collected_ms: u64,
    /// What the tools and git flagged, as the run is shown it (never
    /// branches or worktrees).
    pub flagged: Vec<Flagged>,
    pub branches: Vec<MergedBranch>,
    pub worktrees: Vec<OldWorktree>,
    /// The tools that ran, and the languages no tool checked (with why).
    pub checked: Vec<String>,
    pub not_checked: Vec<String>,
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
    pub flagged: Vec<Flagged>,
    pub branches: Vec<MergedBranch>,
    pub worktrees: Vec<OldWorktree>,
    pub checked: Vec<String>,
    pub not_checked: Vec<String>,
}

/// Take what code collected onto the pass: what was flagged, in order,
/// while it fits [`MAX_FLAGGED_CHARS`]. With something flagged the pass
/// waits for its step; without, it is settled now (or waits for the
/// developer when branches or worktrees can go). Returns whether the
/// developer is told.
pub fn collected(duty: &mut Duty, c: Collected, now_ms: u64) -> bool {
    let mut detail = TidyDetail::of(duty);
    let mut used = 0usize;
    detail.flagged = c
        .flagged
        .into_iter()
        .take_while(|f| {
            used += f.source.len() + f.text.len();
            used <= MAX_FLAGGED_CHARS
        })
        .collect();
    detail.branches = c.branches;
    detail.worktrees = c.worktrees;
    detail.checked = c.checked;
    detail.not_checked = c.not_checked;
    detail.collected_ms = now_ms;
    detail.proposals.clear();
    duty.retry_at_ms = None;
    duty.evidence.push(Evidence {
        source: EvidenceSource::Code,
        at_ms: now_ms,
        text: format!(
            "{} flagged something; {} merged branches, {} old worktrees.",
            count(detail.flagged.len(), "check", "checks"),
            detail.branches.len(),
            detail.worktrees.len()
        ),
        ..Evidence::default()
    });
    let ask = !detail.flagged.is_empty();
    detail.write(duty);
    if ask {
        duty.state = DutyState::Open;
        duty.next_actor = Actor::Doppel;
        duty.step = ASK_STEP.to_string();
        duty.result = Some("Found things to check; a closer look comes next.".to_string());
        return false;
    }
    settle_judged(duty, &detail);
    true
}

/// After the closer look (or with nothing to look at): waits for the
/// developer while a cleanup, a branch or a worktree is on offer, else done.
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
/// looked at says so).
pub fn replaced(duty: &mut Duty) {
    duty.state = DutyState::Done;
    duty.retry_at_ms = None;
    if duty.step != STEP_JUDGED {
        duty.result = Some("Tidy pass: replaced by the next pass before it was looked at.".into());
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

// ---- the closer look -------------------------------------------------------

/// What code read for the run's answer: the line count of each file it
/// names, read after the run (`Material::paths_to_confirm`); a path that is
/// no file or folder of the project is not there.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TidyMaterial {
    pub files: BTreeMap<String, usize>,
}

/// The run (R2 F3): read-only in the project, so it can look up how each
/// flagged thing is used; shown what the tools and git flagged.
#[must_use]
pub fn job(duty: &Duty, this_run: &str) -> StepJob {
    let detail = TidyDetail::of(duty);
    let mut p = String::with_capacity(8 * 1024);
    p.push_str(this_run);
    p.push_str(
        "\n# The task\nThese are things the project's own tools and git flagged as left over. \
         Check how each is used before you call it removable. Propose at most three small \
         cleanups a coding agent could do in one pull request each, with the files. Nothing \
         worth cleaning is a complete answer.\n\nFor each cleanup give a `title` (what to do, \
         under 70 characters), `what` (what to remove, in a sentence or two) and `files` (the \
         files it changes, relative to the project root).\n\n# What was flagged\n",
    );
    for f in &detail.flagged {
        let _ = write!(p, "## {}\n{}\n\n", f.source, f.text);
    }
    StepJob {
        prompt: p,
        schema: schema(),
        tool_less: false,
    }
}

/// The run's answer.
#[must_use]
pub fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["proposals"],
        "properties": {
            "proposals": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["title", "what", "files"],
                    "properties": {
                        "title": { "type": "string" },
                        "what": { "type": "string" },
                        "files": { "type": "array", "items": { "type": "string" } },
                    },
                },
            },
        },
    })
}

/// The cleanups an answer proposes, at most [`MAX_PROPOSALS`], as given.
fn proposed(answer: &Value) -> impl Iterator<Item = &Value> {
    answer
        .get("proposals")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_PROPOSALS)
}

/// The files one proposal names, as project paths: `./` and a `:line`
/// dropped, at most [`MAX_FILES`].
fn files_of(proposal: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in proposal
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(MAX_FILES)
    {
        let f = f.trim().trim_matches('`').trim_start_matches("./");
        let f = match f.rsplit_once(':') {
            Some((p, n)) if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) => p,
            _ => f,
        };
        let f = f.trim_end_matches('/').to_string();
        if !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

/// The files an answer names that code must find before it is taken.
#[must_use]
pub fn named_paths(answer: &Value) -> Vec<String> {
    let mut out: Vec<String> = proposed(answer)
        .flat_map(files_of)
        .filter(|p| path_ok(p))
        .collect();
    out.sort();
    out.dedup();
    out
}

fn text(v: &Value, key: &str, max: usize) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .map(|s| clip(&redact_text(&one_line(s)), max))
        .unwrap_or_default()
}

/// Take the run's answer: at most [`MAX_PROPOSALS`] cleanups, each kept
/// only with a title and files that are all in the project
/// ([`TidyMaterial::files`]); text redacted and clipped. An answer with no
/// list of cleanups is refused (a failed try); an empty list is a complete
/// answer.
pub fn apply_answer(
    duty: &mut Duty,
    answer: &Value,
    material: &TidyMaterial,
    now_ms: u64,
) -> Result<Vec<Tell>, String> {
    if answer.get("proposals").and_then(Value::as_array).is_none() {
        return Err("the answer has no list of cleanups".to_string());
    }
    let mut proposals: Vec<Proposal> = Vec::new();
    let mut left_out = 0usize;
    for p in proposed(answer) {
        let title = text(p, "title", MAX_TITLE_CHARS);
        let files = files_of(p);
        let found = !files.is_empty()
            && files
                .iter()
                .all(|f| path_ok(f) && material.files.contains_key(f));
        if title.is_empty() || !found {
            left_out += 1;
            continue;
        }
        proposals.push(Proposal {
            title,
            what: text(p, "what", MAX_WHAT_CHARS),
            files,
        });
    }
    let mut detail = TidyDetail::of(duty);
    detail.proposals = proposals;
    detail.write(duty);
    duty.origin = Origin::ModelFromProject;
    let mut said = format!(
        "Proposed {}.",
        count(detail.proposals.len(), "cleanup", "cleanups")
    );
    if left_out > 0 {
        let _ = write!(
            said,
            " Left out {}: no title, or a file it names is not in the project.",
            count(left_out, "other", "others")
        );
    }
    duty.evidence.push(Evidence {
        source: EvidenceSource::Model,
        at_ms: now_ms,
        text: said,
        ..Evidence::default()
    });
    settle_judged(duty, &detail);
    Ok(vec![tell(duty)])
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
        if !d.flagged.is_empty() || !d.branches.is_empty() || !d.worktrees.is_empty() {
            out.push(ACTION_SHOW_FINDINGS);
        }
    }
    out.push(ACTION_DROP);
    out
}

/// The source key a cleanup card carries: its files, so a second click on
/// the same cleanup opens the card the first one made.
#[must_use]
pub fn card_source(files: &[String]) -> String {
    let mut files = files.to_vec();
    files.sort();
    format!("tidy:{}", sha8(&files.join("\n")))
}

/// A cleanup card, as a ledger item takes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CleanupCard {
    pub title: String,
    pub why: String,
    /// The files it changes.
    pub evidence: Vec<String>,
    pub prompt: String,
    /// [`card_source`] of its files.
    pub sources: Vec<String>,
}

/// The card for proposal `index`. `None` for an index the pass does not
/// have, or a proposal with no files.
#[must_use]
pub fn cleanup_card(duty: &Duty, index: usize) -> Option<CleanupCard> {
    let d = TidyDetail::of(duty);
    let p = d.proposals.get(index).filter(|p| !p.files.is_empty())?;
    let what = if p.what.is_empty() {
        String::new()
    } else {
        format!("{}\n", p.what)
    };
    let files: Vec<String> = p.files.iter().map(|f| format!("- {f}")).collect();
    let prompt = format!(
        "Clean up in this project, and only this: {}.\n{what}Files:\n{}\nIf something turns \
         out to be used after all, leave it and say so in the pull request. Run the project's \
         checks before you commit.",
        p.title.trim_end_matches('.'),
        files.join("\n")
    );
    Some(CleanupCard {
        title: p.title.clone(),
        why: "A tidy pass found this can go.".to_string(),
        evidence: p.files.clone(),
        prompt,
        sources: vec![card_source(&p.files)],
    })
}

/// What ⋯ Show findings says: the cleanups with their files, what each
/// tool flagged (its first lines), then the branches and worktrees.
#[must_use]
pub fn findings_text(duty: &Duty) -> String {
    let d = TidyDetail::of(duty);
    let mut out = String::new();
    for p in &d.proposals {
        let _ = writeln!(out, "cleanup: {} ({})", p.title, p.files.join(", "));
    }
    for f in &d.flagged {
        let _ = writeln!(out, "{}:", f.source);
        let lines: Vec<&str> = f.text.lines().collect();
        for l in lines.iter().take(SHOWN_LINES) {
            let _ = writeln!(out, "  {l}");
        }
        if lines.len() > SHOWN_LINES {
            let _ = writeln!(out, "  … and {} more lines", lines.len() - SHOWN_LINES);
        }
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
    let n = TidyDetail::of(duty).flagged.len();
    let why = format!(
        "a tidy pass of this project has what {} flagged to check",
        count(n, "check", "checks")
    );
    (why.clone(), why)
}

#[cfg(test)]
mod tests;
