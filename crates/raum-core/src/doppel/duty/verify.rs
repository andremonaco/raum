//! A check a session left open, followed per check, worktree and revision
//! until code confirms the CI run a look names for it.
//!
//! A look reports, per finished turn, what its final message says about
//! the checks for that change (`verify` ops). Code keeps a claim only when
//! the turn was shown and the quote is really in its final message
//! ([`verify_claims`]), and opens one duty per check, worktree and revision
//! ([`apply_verify_claims`]). A beat follows it without a model ([`step`]):
//! until the change is committed, then it keeps the branch's newest CI runs
//! next to the check ([`VerifyDetail::runs`]). The next look is shown them
//! ([`check_lines`]) and says which run covers the check, or that none does
//! (`verify` with the check's id, [`apply_run_answers`]). Code settles the check
//! only when that run was shown with it, passed, and is at the commit or at
//! one that contains it (one ancestry question at the next beat, [`pair`]);
//! the run failing there hands it to the developer, as does a session that
//! left it failing. What doppel cannot confirm (the session could not run
//! it, the change was never committed, no run covered it in a day) is set
//! aside with why ([`set_aside`]): recorded, never green, and not handed
//! to the developer, who heard the session say it.
//!
//! The turns three failed looks in a row read without judging are kept on
//! the ledger (`Ledger::unjudged_turns`) and shown to the next look.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{info, warn};

use super::engine::{CiRun, Look, Reads, Seen};
use super::{
    Actor, COMMIT_WAIT_MS, Duty, DutyKind, DutyState, Evidence, EvidenceSource, GIVE_UP_MS,
    NewDuty, Opened, Revision, Step, Tell, UNJUDGED_KEEP_MS, claim_prefix, one_line, tell,
    turn_claimed, verify_subject,
};
use crate::doppel::model::{DoppelOp, JournalEntry, JournalKind, Ledger};
use crate::doppel::origin::Origin;
use crate::doppel::secrets::redact_text;
use crate::doppel::situation::clip;
use crate::doppel::store::{DoppelStore, DutyFilter};

#[cfg(test)]
mod tests;

/// The op a look reports a finished turn's checks with.
pub const VERIFY_OP: &str = "verify";
/// Claims kept per run.
pub const MAX_CLAIMS_PER_RUN: usize = 10;
/// A quote shorter than this proves nothing.
const MIN_QUOTE_CHARS: usize = 8;
/// Longest quote put into a result.
const MAX_QUOTE_SHOWN: usize = 160;
/// Longest check name put into a title.
const MAX_CHECK_SHOWN: usize = 60;
/// Runs kept next to a check, newest first: what a look is shown of them.
pub const MAX_RUNS_SHOWN: usize = 6;
/// Checks one look is shown with their runs.
pub const MAX_CHECKS_SHOWN: usize = 5;
/// Longest workflow name shown.
const MAX_WORKFLOW_SHOWN: usize = 80;

/// Waiting for the change to be committed.
pub const STEP_COMMIT: &str = "commit";
/// Committed: waiting for a CI run a look names for it.
pub const STEP_CI: &str = "ci";
/// Nothing to follow (not a git repository): only the developer settles it.
pub const STEP_NONE: &str = "none";

/// What a finished turn's final message says about one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimKind {
    /// It was not run, was skipped, or was left to someone else.
    Skipped,
    /// It ran and passed.
    Passed,
    /// It failed and was left failing.
    Failed,
    /// It could not be run.
    Unknown,
}

impl ClaimKind {
    fn parse(kind: &str) -> Option<Self> {
        match kind.trim().to_ascii_lowercase().as_str() {
            "skipped" => Some(Self::Skipped),
            "passed" => Some(Self::Passed),
            "failed" => Some(Self::Failed),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// One `verify` op that held: the turn was shown, finished, and says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyClaim {
    /// The turn's journal entry.
    pub seq: u64,
    pub session: String,
    /// Where the turn ran: its worktree, or the project root.
    pub worktree: String,
    pub revision: Option<Revision>,
    pub kind: ClaimKind,
    /// The check as the message names it.
    pub check: String,
    /// The check as said, lowercase on one line: one duty per turn and
    /// check, part of its subject.
    pub key: String,
    /// The quote from the final message, without its marks, redacted and
    /// clipped for a result line.
    pub quote: String,
}

impl VerifyClaim {
    /// `"{session}#{seq}#{key}"`: what the duty's evidence keeps, so the
    /// turn is never applied twice.
    #[must_use]
    pub fn id(&self) -> String {
        format!("{}{}", claim_prefix(&self.session, self.seq), self.key)
    }

    #[must_use]
    pub fn subject(&self) -> String {
        verify_subject(&self.worktree, self.revision.as_ref(), &self.key)
    }
}

/// Take the `verify` ops out of a run's answer: they are applied to the
/// duties, not to the ledger, which would count them as refused.
pub fn take_verify_ops(ops: &mut Vec<DoppelOp>) -> Vec<DoppelOp> {
    let (verify, rest): (Vec<DoppelOp>, Vec<DoppelOp>) = std::mem::take(ops)
        .into_iter()
        .partition(|op| op.op.trim().eq_ignore_ascii_case(VERIFY_OP));
    *ops = rest;
    verify
}

/// The `verify` ops that hold, at most [`MAX_CLAIMS_PER_RUN`], one per turn
/// and check. A claim holds only when its entry (`41` or `j41`) was shown in
/// this run (`shown`) and is a finished turn, its kind is one of the four,
/// it names a check, and its quote is in that turn's stored final message
/// (whitespace and case aside, its own quote marks and `…` stripped, at
/// least eight characters). `root` is where a turn without a worktree ran.
#[must_use]
pub fn verify_claims(shown: &[JournalEntry], ops: &[DoppelOp], root: &str) -> Vec<VerifyClaim> {
    let mut claims: Vec<VerifyClaim> = Vec::new();
    for op in ops
        .iter()
        .filter(|op| op.op.trim().eq_ignore_ascii_case(VERIFY_OP))
    {
        if claims.len() >= MAX_CLAIMS_PER_RUN {
            break;
        }
        let Some(claim) = claim(shown, op, root) else {
            continue;
        };
        if claims
            .iter()
            .any(|c| c.seq == claim.seq && c.key == claim.key)
        {
            continue;
        }
        claims.push(claim);
    }
    claims
}

fn claim(shown: &[JournalEntry], op: &DoppelOp, root: &str) -> Option<VerifyClaim> {
    let seq = entry_seq(op.id.as_deref()?)?;
    let entry = shown
        .iter()
        .find(|e| e.seq == seq && e.kind == JournalKind::Completed)?;
    let kind = ClaimKind::parse(op.kind.as_deref()?)?;
    let check = op.note.as_deref().map(one_line).unwrap_or_default();
    let key: String = squash(&check).chars().take(MAX_CHECK_SHOWN).collect();
    let key = key.trim_end().to_string();
    if key.is_empty() {
        return None;
    }
    let quote = op
        .evidence
        .iter()
        .flatten()
        .map(|q| strip_quote(q))
        .find(|q| quoted_in(q, &entry.text))?;
    Some(VerifyClaim {
        seq,
        session: entry.session.clone(),
        worktree: entry
            .worktree
            .clone()
            .filter(|w| !w.trim().is_empty())
            .unwrap_or_else(|| root.to_string()),
        revision: entry.revision.clone(),
        kind,
        check: clip(&check, MAX_CHECK_SHOWN),
        key,
        quote: clip(&redact_text(&one_line(quote)), MAX_QUOTE_SHOWN),
    })
}

/// A finished turn's id as a prompt shows it: `41`, `j41` or `[j41]`.
fn entry_seq(id: &str) -> Option<u64> {
    let id = id
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    let digits = id.strip_prefix(['j', 'J']).unwrap_or(id);
    digits.trim().parse().ok()
}

/// A quote without the marks around it: quotes, backticks, `…` and `...`.
fn strip_quote(quote: &str) -> &str {
    const MARKS: &[char] = &['"', '\'', '`', '“', '”', '‘', '’', '«', '»', '…'];
    let mut q = quote.trim();
    loop {
        let before = q;
        q = q
            .trim_matches(|c: char| MARKS.contains(&c) || c.is_whitespace())
            .trim_start_matches("...")
            .trim_end_matches("...");
        if q == before {
            return q;
        }
    }
}

/// Whether `quote` (already stripped) is long enough and in `text`,
/// whitespace and case aside.
fn quoted_in(quote: &str, text: &str) -> bool {
    let quote = squash(quote);
    quote.chars().count() >= MIN_QUOTE_CHARS && squash(text).contains(&quote)
}

fn squash(text: &str) -> String {
    one_line(text).to_lowercase()
}

/// What applying a run's claims did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Applied {
    /// What the developer must be told (a check left failing, or one that
    /// could not be run).
    pub tells: Vec<Tell>,
    /// The turns with at least one claim whose duty now exists, written now
    /// or before (a replay). A turn whose every claim failed to be written
    /// is not here.
    pub applied_verify_seqs: Vec<u64>,
}

/// Open or update one duty per claim, at `verify:<worktree>@<head>#<check>`.
/// A turn any verify duty already holds evidence from is skipped whole (a
/// replay changes nothing, however the check is worded this time). Runs
/// inside the look's ledger mutation; a duty row is its own transaction.
/// A claim that could not be written is logged and leaves its turn out of
/// [`Applied::applied_verify_seqs`].
#[must_use]
pub fn apply_verify_claims(
    store: &DoppelStore,
    slug: &str,
    claims: &[VerifyClaim],
    now_ms: u64,
) -> Applied {
    let mut applied = Applied::default();
    if claims.is_empty() {
        return applied;
    }
    let known: Vec<Duty> = store
        .duties(slug, DutyFilter::All)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Verify)
        .collect();
    let mut turns: Vec<(&str, u64)> = Vec::new();
    for c in claims {
        if !turns.contains(&(c.session.as_str(), c.seq)) {
            turns.push((c.session.as_str(), c.seq));
        }
    }
    for (session, seq) in turns {
        if turn_claimed(&known, session, seq) {
            applied.applied_verify_seqs.push(seq);
            continue;
        }
        let mut written = false;
        for claim in claims
            .iter()
            .filter(|c| c.session == session && c.seq == seq)
        {
            match apply_claim(store, slug, claim, now_ms) {
                Ok(told) => {
                    written = true;
                    applied.tells.extend(told);
                }
                Err(why) => {
                    warn!(project = slug, claim = %claim.id(), why, "doppel: check not followed");
                }
            }
        }
        if written {
            applied.applied_verify_seqs.push(seq);
        }
    }
    applied
}

fn apply_claim(
    store: &DoppelStore,
    slug: &str,
    claim: &VerifyClaim,
    now_ms: u64,
) -> Result<Option<Tell>, String> {
    let evidence = Evidence {
        source: EvidenceSource::Session,
        revision: claim.revision.as_ref().map(|r| r.head.clone()),
        at_ms: now_ms,
        text: claim.quote.clone(),
        url: None,
        claim: Some(claim.id()),
    };
    let new = new_duty(claim, evidence.clone());
    match store
        .open_duty(slug, new.clone(), now_ms)
        .map_err(|e| e.to_string())?
    {
        Opened::New(duty) => Ok(tell(None, &duty, now_ms)),
        // The same check at the same revision is already owed: this turn
        // speaks about it again.
        Opened::Existing(before) => {
            let after = store
                .update_duty(slug, &before.id, now_ms, |d| {
                    if claim.kind != ClaimKind::Skipped {
                        d.state = new.state;
                        d.next_actor = new.next_actor;
                        d.result.clone_from(&new.result);
                        d.retry_at_ms = None;
                    }
                    d.evidence.push(evidence.clone());
                    true
                })
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "the duty could not be rewritten".to_string())?;
            Ok(tell(Some(&before), &after, now_ms))
        }
        Opened::Refused(why) => Err(why.to_string()),
    }
}

/// The duty a claim opens.
fn new_duty(claim: &VerifyClaim, evidence: Evidence) -> NewDuty {
    let quoted = format!("“{}”", claim.quote);
    let follow = match &claim.revision {
        None => STEP_NONE,
        Some(r) if r.dirty => STEP_COMMIT,
        Some(_) => STEP_CI,
    };
    let (state, next_actor, result) = match (claim.kind, &claim.revision) {
        (ClaimKind::Skipped, None) => (
            DutyState::Dropped,
            Actor::Doppel,
            Some("doppel cannot follow it here: this is not a git repository.".to_string()),
        ),
        (ClaimKind::Skipped, Some(_)) => (DutyState::Open, Actor::Doppel, None),
        (ClaimKind::Passed, _) => (
            DutyState::Done,
            Actor::Doppel,
            Some(format!("The session ran it: {quoted}.")),
        ),
        (ClaimKind::Failed, _) => (
            DutyState::Blocked,
            Actor::Developer,
            Some(format!("The session left it failing: {quoted}.")),
        ),
        (ClaimKind::Unknown, _) => (
            DutyState::Dropped,
            Actor::Doppel,
            Some(format!("The session could not run it: {quoted}.")),
        ),
    };
    NewDuty {
        kind: DutyKind::Verify,
        subject: claim.subject(),
        title: title(&claim.check, claim.revision.as_ref()),
        state,
        next_actor,
        step: follow.to_string(),
        anchor: super::Anchor {
            worktree: Some(claim.worktree.clone()),
            revision: claim.revision.clone(),
            check: Some(claim.check.clone()),
            ..super::Anchor::default()
        },
        evidence: vec![evidence],
        result,
        origin: Origin::ModelFromProject,
        ..NewDuty::default()
    }
}

/// `"{check} not confirmed on {branch} at {short}"`, with
/// `", with uncommitted changes"` when the turn left any.
fn title(check: &str, revision: Option<&Revision>) -> String {
    let Some(r) = revision else {
        return format!("{check} not confirmed");
    };
    let on = if r.branch.is_empty() {
        String::new()
    } else {
        format!(" on {}", r.branch)
    };
    let dirty = if r.dirty {
        ", with uncommitted changes"
    } else {
        ""
    };
    format!("{check} not confirmed{on} at {}{dirty}", r.short())
}

// ---- following -----------------------------------------------------------

/// One finished CI run as a look is shown it next to a check.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShownRun {
    /// GitHub's number for the run, the last part of its address.
    pub id: u64,
    pub workflow: String,
    pub head: String,
    pub conclusion: String,
    pub url: String,
}

impl ShownRun {
    /// `None` for a run still going, or whose address carries no number:
    /// it cannot be named.
    fn of(run: &CiRun) -> Option<Self> {
        if run.status != "completed" {
            return None;
        }
        let id = run.url.rsplit('/').next()?.parse().ok()?;
        Some(Self {
            id,
            workflow: run.workflow.clone(),
            head: run.head_sha.clone(),
            conclusion: run.conclusion.clone(),
            url: run.url.clone(),
        })
    }

    fn passed(&self) -> bool {
        self.conclusion == "success"
    }

    fn failed(&self) -> bool {
        matches!(
            self.conclusion.as_str(),
            "failure" | "timed_out" | "startup_failure"
        )
    }

    fn short(&self) -> &str {
        self.head.get(..7).unwrap_or(&self.head)
    }
}

/// A verify duty's runs (its `detail`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VerifyDetail {
    /// The branch's newest finished runs as the last beat read them, at
    /// most [`MAX_RUNS_SHOWN`]: what a look is shown.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<ShownRun>,
    /// The run a look named at another commit: settled or ruled out at the
    /// next beat that learns whether it contains this one ([`pair`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub named: Option<ShownRun>,
    /// Runs a look named whose commit does not contain this one: never
    /// shown again.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ruled_out: Vec<u64>,
}

impl VerifyDetail {
    #[must_use]
    pub fn of(duty: &Duty) -> Self {
        serde_json::from_value(duty.detail.clone()).unwrap_or_default()
    }

    fn write(&self, duty: &mut Duty) {
        duty.detail = serde_json::to_value(self).unwrap_or(Value::Null);
    }
}

/// What a verify duty needs read this beat: its worktree while the change
/// is not committed; the branch's runs after.
pub fn reads(duty: &Duty, reads: &mut Reads) {
    if !duty.state.is_live() {
        return;
    }
    match duty.step.as_str() {
        STEP_COMMIT => {
            if let Some(worktree) = &duty.anchor.worktree {
                reads.worktrees.insert(worktree.clone());
            }
        }
        STEP_CI => {
            if let Some(r) = &duty.anchor.revision
                && !r.branch.is_empty()
            {
                reads.branches.insert(r.branch.clone());
            }
        }
        _ => {}
    }
}

/// The one `(base, head)` pair a live verify duty needs: its commit against
/// the commit of the run a look named for it.
#[must_use]
pub fn pair(duty: &Duty) -> Option<(String, String)> {
    if !duty.state.is_live() || duty.step != STEP_CI {
        return None;
    }
    let rev = duty.anchor.revision.as_ref()?;
    let named = VerifyDetail::of(duty).named?;
    (named.head != rev.head).then(|| (rev.head.clone(), named.head))
}

/// One verify duty's step. Step `commit`: the worktree's head moved
/// (follow the new commit), the worktree is gone, or the change is still
/// not committed after [`COMMIT_WAIT_MS`]. Step `ci`: the run a look named
/// at another commit, once the beat knows whether that commit contains
/// this one; then the branch's runs, kept for the next look, and after
/// [`GIVE_UP_MS`] without a covering run, the developer. A blocked duty
/// only ever moves to done.
#[must_use]
pub fn step(duty: &Duty, _ledger: &Ledger, seen: &Seen) -> Step {
    match duty.step.as_str() {
        STEP_COMMIT => commit_step(duty, seen),
        STEP_CI => ci_step(duty, seen),
        _ => Step::Stay,
    }
}

/// Hand it to the developer with `result`, once: a duty already blocked on
/// them stays as it is. Whether it changed.
fn hand_over(
    d: &mut Duty,
    now: u64,
    result: String,
    source: EvidenceSource,
    url: Option<&str>,
) -> bool {
    if d.state == DutyState::Blocked && d.next_actor == Actor::Developer {
        return false;
    }
    d.state = DutyState::Blocked;
    d.next_actor = Actor::Developer;
    d.evidence.push(Evidence {
        source,
        revision: d.anchor.revision.as_ref().map(|r| r.head.clone()),
        at_ms: now,
        text: result.clone(),
        url: url.filter(|u| !u.is_empty()).map(str::to_owned),
        claim: None,
    });
    d.result = Some(result);
    true
}

/// Stop following a check doppel cannot confirm, keeping `result` as why:
/// recorded and never green, but not the developer's to act on. Whether it
/// changed.
fn set_aside(d: &mut Duty, now: u64, result: String) -> bool {
    if !d.state.is_live() {
        return false;
    }
    d.state = DutyState::Dropped;
    d.next_actor = Actor::Doppel;
    d.retry_at_ms = None;
    d.evidence.push(Evidence {
        source: EvidenceSource::Code,
        revision: d.anchor.revision.as_ref().map(|r| r.head.clone()),
        at_ms: now,
        text: result.clone(),
        ..Evidence::default()
    });
    d.result = Some(result);
    true
}

fn aside(duty: &Duty, now: u64, result: &str) -> Step {
    let mut d = duty.clone();
    if set_aside(&mut d, now, result.to_string()) {
        Step::To(Box::new(d))
    } else {
        Step::Stay
    }
}

fn commit_step(duty: &Duty, seen: &Seen) -> Step {
    let now = seen.now_ms;
    let (Some(worktree), Some(rev)) = (&duty.anchor.worktree, &duty.anchor.revision) else {
        return Step::Stay;
    };
    match seen.worktrees.get(worktree) {
        None | Some(Look::NotAsked) => Step::Stay,
        Some(Look::Blind(why)) => Step::Blind(why.clone()),
        Some(Look::Gone) => aside(
            duty,
            now,
            "The worktree was removed before the change was committed.",
        ),
        Some(Look::Seen(current)) if current.head != rev.head => {
            let mut d = duty.clone();
            d.anchor.revision = Some(current.clone());
            d.step = STEP_CI.to_string();
            d.attempts = 0;
            d.evidence.push(Evidence {
                source: EvidenceSource::Code,
                revision: Some(current.head.clone()),
                at_ms: now,
                text: format!("Committed; now at {}.", current.short()),
                ..Evidence::default()
            });
            Step::To(Box::new(d))
        }
        Some(Look::Seen(_)) if now.saturating_sub(duty.step_since_ms) >= COMMIT_WAIT_MS => {
            aside(duty, now, "The change was not committed.")
        }
        Some(Look::Seen(_)) => Step::Stay,
    }
}

/// `run` covers the check at its commit or one that contains it: done when
/// it passed, on the developer when it failed. Whether it changed.
fn covered(d: &mut Duty, run: &ShownRun, now: u64) -> bool {
    let Some(short) = d.anchor.revision.as_ref().map(|r| r.short().to_string()) else {
        return false;
    };
    let mut detail = VerifyDetail::of(d);
    detail.named = None;
    if run.passed() {
        let check = d.anchor.check.clone().unwrap_or_default();
        let result = format!("CI ran {check} on {short}: {} passed.", run.workflow);
        detail.write(d);
        d.state = DutyState::Done;
        d.next_actor = Actor::Doppel;
        d.retry_at_ms = None;
        d.evidence.push(Evidence {
            source: EvidenceSource::Ci,
            revision: Some(run.head.clone()),
            at_ms: now,
            text: result.clone(),
            url: Some(run.url.clone()).filter(|u| !u.is_empty()),
            claim: None,
        });
        d.result = Some(result);
        true
    } else if run.failed() {
        detail.write(d);
        hand_over(
            d,
            now,
            format!("CI failed on {short}: {}.", run.workflow),
            EvidenceSource::Ci,
            Some(&run.url),
        )
    } else {
        false
    }
}

/// What the session said about the check, as its claim quoted it.
fn session_words(duty: &Duty) -> String {
    duty.evidence
        .iter()
        .find(|e| e.source == EvidenceSource::Session && !e.text.trim().is_empty())
        .map(|e| e.text.clone())
        .or_else(|| duty.anchor.check.clone())
        .unwrap_or_default()
}

fn ci_step(duty: &Duty, seen: &Seen) -> Step {
    let now = seen.now_ms;
    let Some(rev) = duty
        .anchor
        .revision
        .as_ref()
        .filter(|_| duty.state != DutyState::Blocked)
    else {
        // Told already: the developer settles it.
        return Step::Stay;
    };
    let mut d = duty.clone();
    let mut detail = VerifyDetail::of(duty);
    let mut changed = false;
    // The run a look named at another commit: its one ancestry question.
    if let Some(named) = detail.named.clone()
        && let Some(&contains) = seen.contains.get(&(rev.head.clone(), named.head.clone()))
    {
        if contains {
            covered(&mut d, &named, now);
            return Step::To(Box::new(d));
        }
        detail.named = None;
        detail.ruled_out.push(named.id);
        d.evidence.push(Evidence {
            source: EvidenceSource::Code,
            revision: Some(named.head.clone()),
            at_ms: now,
            text: format!(
                "Run {} ({}) is at {}, which does not contain {}.",
                named.id,
                named.workflow,
                named.short(),
                rev.short()
            ),
            url: Some(named.url.clone()).filter(|u| !u.is_empty()),
            claim: None,
        });
        changed = true;
    }
    if rev.branch.is_empty() {
        return Step::Blind("the worktree is not on a branch".to_string());
    }
    let shown: Vec<ShownRun> = match seen.ci.get(&rev.branch) {
        None | Some(Look::NotAsked) => detail.runs.clone(),
        Some(Look::Blind(why)) => return Step::Blind(why.clone()),
        Some(Look::Gone) => return Step::Blind(format!("no runs listed for {}", rev.branch)),
        Some(Look::Seen(runs)) => {
            let mut shown: Vec<ShownRun> = Vec::new();
            for run in runs.iter().filter_map(ShownRun::of) {
                if !detail.ruled_out.contains(&run.id) && !shown.iter().any(|r| r.id == run.id) {
                    shown.push(run);
                }
            }
            shown.truncate(MAX_RUNS_SHOWN);
            shown
        }
    };
    // A day without a run confirmed for it, a named one whose commit git
    // could not place included.
    if now.saturating_sub(duty.step_since_ms) >= GIVE_UP_MS {
        detail.named = None;
        detail.runs = shown;
        detail.write(&mut d);
        set_aside(
            &mut d,
            now,
            format!(
                "No CI run was confirmed for it in a day. The session said: “{}”.",
                session_words(duty)
            ),
        );
        return Step::To(Box::new(d));
    }
    if shown != detail.runs {
        detail.runs = shown;
        changed = true;
    }
    if !changed {
        return Step::Stay;
    }
    detail.write(&mut d);
    Step::To(Box::new(d))
}

// ---- what a look says about the runs --------------------------------------

/// The checks a look is shown with their runs: live, committed (step
/// `ci`), not handed to the developer yet, no named run waiting for its
/// ancestry question, at least one run; the oldest first, at most
/// [`MAX_CHECKS_SHOWN`].
#[must_use]
pub fn open_checks(duties: &[Duty]) -> Vec<Duty> {
    let mut checks: Vec<Duty> = duties
        .iter()
        .filter(|d| {
            d.kind == DutyKind::Verify
                && d.state.is_live()
                && d.state != DutyState::Blocked
                && d.step == STEP_CI
                && d.anchor.revision.is_some()
        })
        .filter(|d| {
            let detail = VerifyDetail::of(d);
            detail.named.is_none() && !detail.runs.is_empty()
        })
        .cloned()
        .collect();
    checks.sort_by(|a, b| a.created_at_ms.cmp(&b.created_at_ms).then(a.id.cmp(&b.id)));
    checks.truncate(MAX_CHECKS_SHOWN);
    checks
}

/// The lines a look is shown for `checks` ([`open_checks`]): each check
/// with its id and the session's words, then its runs with their number,
/// workflow, result and commit.
#[must_use]
pub fn check_lines(checks: &[Duty]) -> Vec<String> {
    let mut lines = Vec::new();
    for duty in checks {
        let Some(rev) = &duty.anchor.revision else {
            continue;
        };
        lines.push(format!(
            "[{}] {} — the session said: “{}”",
            duty.id,
            one_line(&duty.title),
            one_line(&redact_text(&session_words(duty)))
        ));
        for run in VerifyDetail::of(duty).runs {
            let here = if run.head == rev.head {
                " (this commit)"
            } else {
                ""
            };
            lines.push(format!(
                "  run {}: {}, {}, at {}{here}",
                run.id,
                clip(&one_line(&redact_text(&run.workflow)), MAX_WORKFLOW_SHOWN),
                one_line(&run.conclusion),
                run.short()
            ));
        }
    }
    lines
}

/// Apply what a look said about the checks it was shown (`shown`, as it
/// rendered them): a `verify` op with a check's id, `kind` `covered` and the
/// run's number in `note`, or `kind` `none`; the first per check. A named
/// run counts only when it is one of the runs shown with that check and it
/// passed or failed: at the check's commit it settles the check now when it
/// passed and hands it to the developer when it failed; at another commit
/// it waits for the next beat's ancestry question ([`pair`]). Any other
/// run, and `none`, change nothing. Returns how many ops were about a shown check, and what the
/// developer must be told.
pub fn apply_run_answers(
    store: &DoppelStore,
    slug: &str,
    shown: &[Duty],
    ops: &[DoppelOp],
    now_ms: u64,
) -> (usize, Vec<Tell>) {
    let mut answered: Vec<&str> = Vec::new();
    let mut tells = Vec::new();
    for op in ops
        .iter()
        .filter(|op| op.op.trim().eq_ignore_ascii_case(VERIFY_OP))
    {
        let id = op
            .id
            .as_deref()
            .unwrap_or_default()
            .trim()
            .trim_matches(['[', ']']);
        let Some(check) = shown
            .iter()
            .find(|d| d.id == id && !answered.contains(&d.id.as_str()))
        else {
            continue;
        };
        answered.push(&check.id);
        if !op
            .kind
            .as_deref()
            .is_some_and(|k| k.trim().eq_ignore_ascii_case("covered"))
        {
            continue;
        }
        let number: String = op
            .note
            .as_deref()
            .unwrap_or_default()
            .chars()
            .filter(char::is_ascii_digit)
            .collect();
        // A cancelled or skipped run says nothing about the check.
        let Some(run) = VerifyDetail::of(check)
            .runs
            .into_iter()
            .find(|r| number.parse() == Ok(r.id) && (r.passed() || r.failed()))
        else {
            info!(project = slug, duty = %check.id, "doppel: a look named no run it was shown");
            continue;
        };
        let mut before = None;
        let written = store.update_duty(slug, &check.id, now_ms, |d| {
            before = Some(d.clone());
            let Some(rev) = d.anchor.revision.clone().filter(|_| {
                d.state.is_live()
                    && d.state != DutyState::Blocked
                    && d.step == STEP_CI
                    && d.anchor.revision == check.anchor.revision
            }) else {
                return false;
            };
            if run.head == rev.head {
                return covered(d, &run, now_ms);
            }
            let mut detail = VerifyDetail::of(d);
            detail.named = Some(run.clone());
            detail.write(d);
            d.retry_at_ms = None;
            d.evidence.push(Evidence {
                source: EvidenceSource::Model,
                revision: Some(run.head.clone()),
                at_ms: now_ms,
                text: format!(
                    "A look named run {} ({}) at {}.",
                    run.id,
                    run.workflow,
                    run.short()
                ),
                url: Some(run.url.clone()).filter(|u| !u.is_empty()),
                claim: None,
            });
            true
        });
        match written {
            Ok(Some(after)) => tells.extend(tell(before.as_ref(), &after, now_ms)),
            Ok(None) => {}
            Err(e) => {
                warn!(project = slug, duty = %check.id, %e, "doppel: a named run was not written");
            }
        }
    }
    (answered.len(), tells)
}

// ---- turns a failed look skipped -----------------------------------------

impl Ledger {
    /// Keep finished turns a look read without judging, so the next look is
    /// shown them again. A seq already kept keeps its first time. Returns
    /// whether anything was added.
    pub fn keep_unjudged(&mut self, seqs: &[u64], now_ms: u64) -> bool {
        let mut added = false;
        for &seq in seqs {
            if let std::collections::btree_map::Entry::Vacant(e) = self.unjudged_turns.entry(seq) {
                e.insert(now_ms);
                added = true;
            }
        }
        added
    }

    /// These turns were judged (or their entries are gone): forget them.
    /// Returns whether any was kept.
    pub fn judged(&mut self, seqs: &[u64]) -> bool {
        let before = self.unjudged_turns.len();
        self.unjudged_turns.retain(|seq, _| !seqs.contains(seq));
        self.unjudged_turns.len() != before
    }

    /// Drop the turns kept longer than [`UNJUDGED_KEEP_MS`]; returns them.
    pub fn expire_unjudged(&mut self, now_ms: u64) -> Vec<u64> {
        let old: Vec<u64> = self
            .unjudged_turns
            .iter()
            .filter(|(_, at)| now_ms.saturating_sub(**at) >= UNJUDGED_KEEP_MS)
            .map(|(seq, _)| *seq)
            .collect();
        if !old.is_empty() {
            info!(turns = ?old, "doppel: finished turns no look judged in a week, dropped");
            self.judged(&old);
        }
        old
    }
}
