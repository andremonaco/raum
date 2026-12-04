//! A check a session left open, followed per check, worktree and revision
//! to its own receipt or a CI workflow known to run it.
//!
//! A look reports, per finished turn, what its final message says about
//! the checks for that change (`verify` ops). Code keeps a claim only when
//! the turn was shown and the quote is really in its final message
//! ([`verify_claims`]), opens one duty per check, worktree and revision
//! ([`apply_verify_claims`]), and from then on follows it without a model
//! ([`step`]): until the change is committed, then until a later session
//! ran the same check on that work or a workflow known to run it finished
//! at that commit. Running out of time ends on the developer, never green.
//!
//! The turns three failed looks in a row read without judging are kept on
//! the ledger (`Ledger::unjudged_turns`) and shown to the next look.

use std::collections::BTreeMap;

use tracing::{info, warn};

use super::engine::{CiRun, Look, Reads, Seen};
use super::{
    Actor, COMMIT_WAIT_MS, Duty, DutyKind, DutyState, Evidence, EvidenceSource, GIVE_UP_MS,
    NewDuty, Opened, Revision, Step, Tell, UNJUDGED_KEEP_MS, check_key, claim_prefix, tell,
    turn_claimed, verify_subject,
};
use crate::doppel::model::{DoppelOp, JournalEntry, JournalKind, Ledger};
use crate::doppel::origin::Origin;
use crate::doppel::secrets::redact_text;
use crate::doppel::store::{DoppelStore, DutyFilter};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod workflow_tests;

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
/// Commits a duty asks about per beat, for runs and receipts on others.
const MAX_PAIRS_PER_DUTY: usize = 12;

/// Waiting for the change to be committed.
pub const STEP_COMMIT: &str = "commit";
/// Waiting for a workflow known to run the check, or a later receipt.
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
    pub check_key: String,
    /// The quote from the final message, without its marks, redacted and
    /// clipped for a result line.
    pub quote: String,
}

impl VerifyClaim {
    /// `"{session}#{seq}#{check key}"`: what the duty's evidence keeps, so
    /// the turn is never applied twice.
    #[must_use]
    pub fn id(&self) -> String {
        format!(
            "{}{}",
            claim_prefix(&self.session, self.seq),
            self.check_key
        )
    }

    #[must_use]
    pub fn subject(&self) -> String {
        verify_subject(&self.worktree, self.revision.as_ref(), &self.check_key)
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
            .any(|c| c.seq == claim.seq && c.check_key == claim.check_key)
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
    let key = check_key(&check);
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
        check_key: key,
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

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out = out.trim_end().to_string();
    out.push('…');
    out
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
            DutyState::Blocked,
            Actor::Developer,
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
            DutyState::Blocked,
            Actor::Developer,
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
            session: Some(claim.session.clone()),
            worktree: Some(claim.worktree.clone()),
            revision: claim.revision.clone(),
            check: Some(claim.check.clone()),
            check_key: Some(claim.check_key.clone()),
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

/// The settled verify duties a later session's own words closed: done,
/// their last evidence from a session. Each is a receipt for live duties
/// of the same check and worktree at a revision it includes.
#[must_use]
pub fn receipts(duties: &[Duty]) -> Vec<Duty> {
    duties
        .iter()
        .filter(|d| d.kind == DutyKind::Verify && d.state == DutyState::Done)
        .filter(|d| {
            d.evidence
                .last()
                .is_some_and(|e| e.source == EvidenceSource::Session)
        })
        .cloned()
        .collect()
}

/// What a verify duty needs read this beat: its worktree while the change
/// is not committed; the branch's runs and the workflow files at the
/// commit after.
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
            if let Some(r) = &duty.anchor.revision {
                if !r.branch.is_empty() {
                    reads.branches.insert(r.branch.clone());
                }
                reads.workflow_heads.insert(r.head.clone());
            }
        }
        _ => {}
    }
}

/// The `(base, head)` pairs whose ancestry a live verify duty needs: its
/// commit against the commits of the branch's runs (step `ci`) and, for a
/// committed revision, against the receipts of the same check.
#[must_use]
pub fn pairs(
    duty: &Duty,
    ci: &BTreeMap<String, Look<Vec<CiRun>>>,
    receipts: &[Duty],
) -> Vec<(String, String)> {
    let Some(rev) = duty
        .anchor
        .revision
        .as_ref()
        .filter(|_| duty.state.is_live())
    else {
        return Vec::new();
    };
    let mut heads: Vec<String> = Vec::new();
    let mut add = |head: &str| {
        if !head.is_empty() && head != rev.head && !heads.iter().any(|h| h == head) {
            heads.push(head.to_string());
        }
    };
    if !rev.dirty {
        for receipt in receipts.iter().filter(|r| same_check(duty, r)) {
            if let Some(r) = &receipt.anchor.revision {
                add(&r.head);
            }
        }
    }
    if duty.step == STEP_CI
        && let Some(Look::Seen(runs)) = ci.get(&rev.branch)
    {
        for run in runs {
            add(&run.head_sha);
        }
    }
    heads
        .into_iter()
        .take(MAX_PAIRS_PER_DUTY)
        .map(|h| (rev.head.clone(), h))
        .collect()
}

fn same_check(duty: &Duty, other: &Duty) -> bool {
    other.id != duty.id
        && other.anchor.worktree.is_some()
        && other.anchor.worktree == duty.anchor.worktree
        && other.anchor.check_key.is_some()
        && other.anchor.check_key == duty.anchor.check_key
}

/// Whether `head` includes `base`: the same commit, or the beat saw it.
pub(super) fn includes(seen: &Seen, base: &str, head: &str) -> bool {
    base == head
        || seen
            .contains
            .get(&(base.to_string(), head.to_string()))
            .copied()
            .unwrap_or(false)
}

/// One verify duty's step. First a receipt: a later session ran the same
/// check in the same worktree on a revision that includes this one. Then,
/// step `commit`: the worktree's head moved (follow the new commit), the
/// worktree is gone, or the change is still not committed after
/// [`COMMIT_WAIT_MS`]. Step `ci`: the workflows known to run the check at
/// the commit, and their newest finished runs on the branch at that commit
/// or one that includes it. A blocked duty only ever moves to done.
#[must_use]
pub fn step(duty: &Duty, _ledger: &Ledger, seen: &Seen, receipts: &[Duty]) -> Step {
    if let Some(receipt) = receipt_for(duty, seen, receipts) {
        return settled_by_receipt(duty, receipt, seen.now_ms);
    }
    match duty.step.as_str() {
        STEP_COMMIT => commit_step(duty, seen),
        STEP_CI => ci_step(duty, seen),
        _ => Step::Stay,
    }
}

fn receipt_for<'a>(duty: &Duty, seen: &Seen, receipts: &'a [Duty]) -> Option<&'a Duty> {
    let rev = duty.anchor.revision.as_ref()?;
    receipts.iter().filter(|r| same_check(duty, r)).find(|r| {
        let Some(theirs) = &r.anchor.revision else {
            return false;
        };
        if theirs.head == rev.head {
            // Uncommitted work is only vouched for by a run on the same
            // uncommitted work.
            theirs.dirty || !rev.dirty
        } else {
            !rev.dirty && includes(seen, &rev.head, &theirs.head)
        }
    })
}

fn settled_by_receipt(duty: &Duty, receipt: &Duty, now: u64) -> Step {
    let quote = receipt
        .evidence
        .iter()
        .rev()
        .find(|e| e.source == EvidenceSource::Session)
        .map(|e| e.text.clone())
        .unwrap_or_default();
    let mut d = duty.clone();
    d.state = DutyState::Done;
    d.next_actor = Actor::Doppel;
    d.result = Some(format!("A later session ran it: “{quote}”."));
    d.retry_at_ms = None;
    d.evidence.push(Evidence {
        source: EvidenceSource::Session,
        revision: receipt.anchor.revision.as_ref().map(|r| r.head.clone()),
        at_ms: now,
        text: quote,
        ..Evidence::default()
    });
    Step::To(Box::new(d))
}

/// Hand it to the developer with `result`, once: a duty already blocked on
/// them stays as it is.
fn block(duty: &Duty, now: u64, result: String, source: EvidenceSource, url: Option<&str>) -> Step {
    if duty.state == DutyState::Blocked && duty.next_actor == Actor::Developer {
        return Step::Stay;
    }
    let mut d = duty.clone();
    d.state = DutyState::Blocked;
    d.next_actor = Actor::Developer;
    d.evidence.push(Evidence {
        source,
        revision: d.anchor.revision.as_ref().map(|r| r.head.clone()),
        at_ms: now,
        text: result.clone(),
        url: url.map(str::to_owned),
        claim: None,
    });
    d.result = Some(result);
    Step::To(Box::new(d))
}

fn commit_step(duty: &Duty, seen: &Seen) -> Step {
    let now = seen.now_ms;
    let (Some(worktree), Some(rev)) = (&duty.anchor.worktree, &duty.anchor.revision) else {
        return Step::Stay;
    };
    match seen.worktrees.get(worktree) {
        None | Some(Look::NotAsked) => Step::Stay,
        Some(Look::Blind(why)) => Step::Blind(why.clone()),
        Some(Look::Gone) => block(
            duty,
            now,
            "The worktree was removed before the change was committed.".to_string(),
            EvidenceSource::Code,
            None,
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
        Some(Look::Seen(_)) if now.saturating_sub(duty.step_since_ms) >= COMMIT_WAIT_MS => block(
            duty,
            now,
            "The change is still not committed.".to_string(),
            EvidenceSource::Code,
            None,
        ),
        Some(Look::Seen(_)) => Step::Stay,
    }
}

/// A run's result for the check.
enum Verdict<'a> {
    Passed(&'a CiRun),
    Failed(&'a CiRun),
}

fn ci_step(duty: &Duty, seen: &Seen) -> Step {
    let now = seen.now_ms;
    let (Some(rev), Some(key)) = (&duty.anchor.revision, &duty.anchor.check_key) else {
        return Step::Stay;
    };
    let check = duty.anchor.check.as_deref().unwrap_or(key);
    let short = rev.short();
    let files = match seen.workflows.get(&rev.head) {
        None | Some(Look::NotAsked) => return Step::Stay,
        Some(Look::Blind(why)) => return Step::Blind(why.clone()),
        Some(Look::Gone) => {
            return block(
                duty,
                now,
                format!("Commit {short} is no longer in the repository."),
                EvidenceSource::Code,
                None,
            );
        }
        Some(Look::Seen(files)) => files,
    };
    let known = workflows_running(key, files);
    if known.is_empty() {
        return block(
            duty,
            now,
            format!("No CI workflow is known to run {check}."),
            EvidenceSource::Code,
            None,
        );
    }
    if rev.branch.is_empty() {
        return Step::Blind("the worktree is not on a branch".to_string());
    }
    let runs = match seen.ci.get(&rev.branch) {
        None | Some(Look::NotAsked) => return Step::Stay,
        Some(Look::Blind(why)) => return Step::Blind(why.clone()),
        Some(Look::Gone) => return Step::Blind(format!("no runs listed for {}", rev.branch)),
        Some(Look::Seen(runs)) => runs,
    };
    let mut verdicts: Vec<Verdict<'_>> = Vec::new();
    let mut running = false;
    for workflow in &known {
        // Newest first: the newest finished run at this commit or a later
        // one decides; a cancelled or skipped run is no result.
        for run in runs
            .iter()
            .filter(|r| &r.workflow == workflow && includes(seen, &rev.head, &r.head_sha))
        {
            if run.status != "completed" {
                running = true;
                continue;
            }
            match run.conclusion.as_str() {
                "success" => {
                    verdicts.push(Verdict::Passed(run));
                    break;
                }
                "failure" | "timed_out" | "startup_failure" => {
                    verdicts.push(Verdict::Failed(run));
                    break;
                }
                _ => {}
            }
        }
    }
    if let Some(Verdict::Failed(run)) = verdicts.iter().find(|v| matches!(v, Verdict::Failed(_))) {
        return block(
            duty,
            now,
            format!("CI failed on {short}: {}.", run.workflow),
            EvidenceSource::Ci,
            Some(&run.url),
        );
    }
    if let Some(Verdict::Passed(run)) = verdicts.first() {
        let mut d = duty.clone();
        let result = format!("CI ran {check} on {short}: {} passed.", run.workflow);
        d.state = DutyState::Done;
        d.next_actor = Actor::Doppel;
        d.retry_at_ms = None;
        d.evidence.push(Evidence {
            source: EvidenceSource::Ci,
            revision: Some(run.head_sha.clone()),
            at_ms: now,
            text: result.clone(),
            url: Some(run.url.clone()).filter(|u| !u.is_empty()),
            claim: None,
        });
        d.result = Some(result);
        return Step::To(Box::new(d));
    }
    if now.saturating_sub(duty.step_since_ms) >= GIVE_UP_MS {
        return block(
            duty,
            now,
            format!("No run of {} for {short} in a day.", known.join(" or ")),
            EvidenceSource::Ci,
            None,
        );
    }
    if running && duty.state != DutyState::Blocked && duty.state != DutyState::Waiting {
        let mut d = duty.clone();
        d.state = DutyState::Waiting;
        d.next_actor = Actor::Outside;
        return Step::To(Box::new(d));
    }
    Step::Stay
}

// ---- which workflows run a check -----------------------------------------

/// Words too common to name a check on their own in a command line.
const GENERIC_WORDS: &[&str] = &["test", "check", "build", "ci"];

/// The workflows (their top-level `name:`, else their path, as `gh run
/// list` names them) known to run the check `check_key`, from their files
/// as `(path, text)`. A line scan, no YAML parser:
///
/// - a key of two words or more ("cargo test") matches a `run:` line, or a
///   line of a `run: |` block, that contains it;
/// - a one-word key ("e2e") matches a job id or a job or step `name:` equal
///   to it (a trailing "s" aside), and a `run:` line holding it as a whole
///   word, unless it is one of `test`, `check`, `build`, `ci`.
///
/// No match means unknown, never a guess.
#[must_use]
pub fn workflows_running(check_key: &str, files: &[(String, String)]) -> Vec<String> {
    let key = squash(check_key);
    if key.is_empty() {
        return Vec::new();
    }
    let mut names: Vec<String> = Vec::new();
    for (path, text) in files {
        if runs_check(&key, text) {
            let name = workflow_name(text).unwrap_or_else(|| path.clone());
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// A YAML scalar without its quotes and trailing comment.
fn scalar(value: &str) -> &str {
    let value = value.trim();
    let value = if value.starts_with(['"', '\'']) {
        value
    } else {
        value.split(" #").next().unwrap_or(value).trim()
    };
    value.trim_matches(['"', '\'']).trim()
}

/// The workflow's own top-level `name:`.
fn workflow_name(text: &str) -> Option<String> {
    text.lines()
        .filter(|l| indent(l) == 0)
        .find_map(|l| l.strip_prefix("name:"))
        .map(scalar)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

fn runs_check(key: &str, text: &str) -> bool {
    let one_word = !key.contains(' ');
    let names_it = |name: &str| {
        let name = squash(name);
        name == key || name.strip_suffix('s') == Some(key) || key.strip_suffix('s') == Some(&name)
    };
    let in_command = |line: &str| {
        let line = squash(line);
        if one_word {
            !GENERIC_WORDS.contains(&key)
                && line
                    .split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'))
                    .any(|w| w == key)
        } else {
            line.contains(key)
        }
    };
    let mut in_jobs = false;
    let mut job_indent: Option<usize> = None;
    let mut block_at: Option<usize> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let at = indent(line);
        if let Some(run_at) = block_at {
            if at > run_at {
                if in_command(trimmed) {
                    return true;
                }
                continue;
            }
            block_at = None;
        }
        if at == 0 {
            in_jobs = trimmed.trim_end() == "jobs:";
            job_indent = None;
            continue;
        }
        if in_jobs {
            let indent_of_jobs = *job_indent.get_or_insert(at);
            if at == indent_of_jobs
                && let Some(id) = trimmed.trim_end().strip_suffix(':')
                && one_word
                && names_it(scalar(id))
            {
                return true;
            }
        }
        let item = trimmed.strip_prefix("- ").unwrap_or(trimmed);
        if let Some(name) = item.strip_prefix("name:") {
            if one_word && names_it(scalar(name)) {
                return true;
            }
        } else if let Some(command) = item.strip_prefix("run:") {
            let command = command.trim();
            if command.starts_with(['|', '>']) {
                // The block's lines are indented past the `run:` key.
                block_at = Some(at + (trimmed.len() - item.len()));
            } else if in_command(command) {
                return true;
            }
        }
    }
    false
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
