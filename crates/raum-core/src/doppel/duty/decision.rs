//! What an investigation decided, and who acts on it next (plan 40, P4.5,
//! gap 7).
//!
//! Every investigation report on a card ends in one decision line
//! ([`parse_decision`]): worth fixing, one question for the developer, or not
//! a real problem. Code reads that line, never the prose, and opens one
//! decision duty per finished report ([`decision_subject`]):
//!
//! - **fix**: the card recommends a fix and the duty waits on the developer.
//!   Nothing starts a fix here; the developer does, from the card.
//! - **ask**: the duty waits on the developer's answer.
//! - **unfounded**: the card is closed restorably and the duty is done. A
//!   card raised from text written outside the project, or a report from a
//!   run that could read web pages, is never closed on that word: the
//!   developer is asked to close it instead.
//! - no line: the developer is asked "Fix it, or close it?".
//!
//! A waiting decision settles when the card is acted on (a session took it,
//! it was marked done or closed, the card is gone) or the developer answered
//! the message that carries it ([`settled`]). Snoozing it changes nothing.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use super::engine::Seen;
use super::{
    Actor, Anchor, Duty, DutyKind, DutyState, Evidence, EvidenceSource, NewDuty, Step,
    decision_subject,
};
use crate::doppel::model::{DoppelItem, EscalationMode, ItemStatus, Ledger};
use crate::doppel::origin::Origin;
use crate::doppel::secrets::redact_text;
use crate::doppel::store::{DoppelStore, DutyFilter};
use crate::store::StoreError;

#[cfg(test)]
mod tests;

/// The one step a decision duty has: waiting for the card to be acted on
/// or the message to be answered.
pub const STEP_DECIDE: &str = "decide";
/// What the developer is asked when the report ended without a decision.
pub const NO_DECISION_QUESTION: &str = "Fix it, or close it?";
/// Characters of the decision line kept.
const MAX_DECISION_LINE: usize = 200;
/// Characters of the card's title kept in the duty's title.
const MAX_TITLE: usize = 120;

/// The three decisions an investigation may end in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Worth fixing; the line says the change.
    Fix,
    /// One question for the developer; the line is the question.
    Ask,
    /// Not a real problem here; the line says why.
    Unfounded,
}

static DECISION_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^DECISION:\s*(fix|ask|unfounded)\s*[—–:-]\s*(.+)$").expect("decision pattern")
});

/// The decision line a report ends with: its last non-empty line, read as
/// `DECISION: fix|ask|unfounded — <line>` (an em dash, an en dash, a hyphen
/// or a colon; any case; markdown emphasis around it ignored). The line is
/// redacted and clipped to 200 characters. `None` when the last line is not
/// one, or says nothing after the verdict.
#[must_use]
pub fn parse_decision(report: &str) -> Option<(Verdict, String)> {
    let last = report.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    let last = last
        .trim_matches(|c: char| matches!(c, '*' | '_' | '`') || c.is_whitespace())
        .trim();
    let caps = DECISION_LINE.captures(last)?;
    let verdict = match caps.get(1)?.as_str().to_ascii_lowercase().as_str() {
        "fix" => Verdict::Fix,
        "ask" => Verdict::Ask,
        "unfounded" => Verdict::Unfounded,
        _ => return None,
    };
    let line = clip(&redact_text(caps.get(2)?.as_str()), MAX_DECISION_LINE);
    if line.is_empty() {
        return None;
    }
    Some((verdict, line))
}

/// The report without its decision line, for the gist the thread shows (the
/// message says the decision itself).
#[must_use]
pub fn report_body(report: &str) -> &str {
    if parse_decision(report).is_none() {
        return report.trim_end();
    }
    let trimmed = report.trim_end();
    trimmed
        .rfind('\n')
        .map_or("", |at| trimmed[..at].trim_end())
}

/// What one finished investigation of a card decided, as code read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// `None`: the report ended without a decision line.
    pub verdict: Option<Verdict>,
    /// The line after the verdict; the question when there was none.
    pub line: String,
    /// The card was raised from text written outside the project, or the
    /// investigation could read web pages. It may have been steered by that
    /// text, so "not a real problem" does not close it on its own.
    pub outside: bool,
}

impl Decision {
    /// Read the decision a report ends with.
    #[must_use]
    pub fn read(report: &str, outside: bool) -> Self {
        match parse_decision(report) {
            Some((verdict, line)) => Self {
                verdict: Some(verdict),
                line,
                outside,
            },
            None => Self {
                verdict: None,
                line: NO_DECISION_QUESTION.to_string(),
                outside,
            },
        }
    }

    /// Whether code closes the card on it: "not a real problem", from an
    /// investigation of a card raised inside the project.
    #[must_use]
    pub fn closes_card(&self) -> bool {
        self.verdict == Some(Verdict::Unfounded) && !self.outside
    }

    /// The line without a closing full stop, for a sentence around it.
    fn bare(&self) -> &str {
        self.line.trim().trim_end_matches('.').trim_end()
    }

    /// The duty's one line for the developer.
    #[must_use]
    pub fn result(&self) -> String {
        match self.verdict {
            Some(Verdict::Fix) => format!("Worth fixing: {}.", self.bare()),
            Some(Verdict::Unfounded) if self.outside => format!(
                "It may not be a real problem: {}. Close the card if you agree.",
                self.bare()
            ),
            Some(Verdict::Unfounded) => format!("Closed: {}.", self.bare()),
            Some(Verdict::Ask) | None => self.line.trim().to_string(),
        }
    }

    /// The message that carries the decision into the thread. `gist`: the
    /// start of the report (without its decision line).
    #[must_use]
    pub fn message(&self, gist: &str) -> String {
        let gist = gist.trim();
        let text = match self.verdict {
            Some(Verdict::Fix) => {
                format!(
                    "Investigation finished. Worth fixing: {}. {gist}",
                    self.bare()
                )
            }
            Some(Verdict::Unfounded) if self.outside => format!(
                "Investigation finished. It may not be a real problem: {}. Close the card if you \
                 agree. {gist}",
                self.bare()
            ),
            Some(Verdict::Unfounded) => {
                format!(
                    "Investigation finished. Not a real problem: {}.",
                    self.bare()
                )
            }
            Some(Verdict::Ask) | None => {
                format!(
                    "Investigation finished. A question for you: {} {gist}",
                    self.line.trim()
                )
            }
        };
        text.trim().to_string()
    }

    /// The evidence line: the decision as the report stated it.
    fn evidence(&self, now_ms: u64) -> Evidence {
        let text = match self.verdict {
            Some(v) => format!(
                "The report decided {}: {}",
                match v {
                    Verdict::Fix => "fix",
                    Verdict::Ask => "ask",
                    Verdict::Unfounded => "unfounded",
                },
                self.line
            ),
            None => "The report ended without a decision.".to_string(),
        };
        Evidence {
            source: EvidenceSource::Research,
            at_ms: now_ms,
            text,
            ..Evidence::default()
        }
    }
}

/// The decision duty for one finished investigation of `item`, opened at
/// `now_ms`: done when code closes the card on it, else waiting on the
/// developer. Its origin is the run's: a model that read the project, or
/// one that read outside text when the card came from such text or the run
/// could read web pages ([`Decision::outside`]).
#[must_use]
pub fn new_decision(item: &DoppelItem, decision: &Decision, now_ms: u64) -> NewDuty {
    let state = if decision.closes_card() {
        DutyState::Done
    } else {
        DutyState::Waiting
    };
    NewDuty {
        kind: DutyKind::Decision,
        subject: decision_subject(&item.id, now_ms),
        title: format!(
            "Investigated: {}",
            clip(&redact_text(&item.title), MAX_TITLE)
        ),
        state,
        next_actor: Actor::Developer,
        step: STEP_DECIDE.to_string(),
        anchor: Anchor::default(),
        evidence: vec![decision.evidence(now_ms)],
        result: Some(decision.result()),
        item_id: Some(item.id.clone()),
        origin: Origin::of_run(item.outside_input || decision.outside),
        observed_at_ms: now_ms,
        ..NewDuty::default()
    }
}

/// What the decision changes on the card: a fix is recommended while the
/// card is open; "not a real problem" closes it restorably. Never starts a
/// fix or a run. Returns whether the ledger changed.
pub fn apply(ledger: &mut Ledger, item_id: &str, decision: &Decision, now_ms: u64) -> bool {
    match decision.verdict {
        Some(Verdict::Fix) => ledger.item_mut(item_id).is_some_and(|item| {
            if item.status != ItemStatus::Open || item.recommended == Some(EscalationMode::Fix) {
                return false;
            }
            item.recommended = Some(EscalationMode::Fix);
            item.updated_at_ms = now_ms;
            true
        }),
        Some(Verdict::Unfounded) if decision.closes_card() => {
            ledger.close_unfounded(item_id, &decision.line, now_ms)
        }
        _ => false,
    }
}

/// Whether a live decision is settled, why, and by whose evidence: the
/// developer answered the message that carries it, or its card was acted
/// on. A snoozed or untouched card leaves it waiting.
#[must_use]
pub fn settled(
    duty: &Duty,
    ledger: &Ledger,
    replied: &BTreeSet<u64>,
) -> Option<(&'static str, EvidenceSource)> {
    if duty.kind != DutyKind::Decision || !duty.state.is_live() {
        return None;
    }
    if duty
        .anchor
        .message_seq
        .is_some_and(|seq| replied.contains(&seq))
    {
        return Some(("You answered.", EvidenceSource::Developer));
    }
    let item_id = duty.item_id.as_deref()?;
    let Some(item) = ledger.items.iter().find(|i| i.id == item_id) else {
        return Some(("The card is gone.", EvidenceSource::Code));
    };
    match item.status {
        ItemStatus::Claimed | ItemStatus::Landed => {
            Some(("A session took it on.", EvidenceSource::Session))
        }
        ItemStatus::Done => Some(("Marked done.", EvidenceSource::Code)),
        ItemStatus::Dismissed | ItemStatus::Retired | ItemStatus::Ignored => {
            Some(("Closed.", EvidenceSource::Code))
        }
        ItemStatus::Open | ItemStatus::Snoozed => None,
    }
}

/// `duty` settled: done, with why as its result and its evidence.
fn done(duty: &Duty, why: &str, source: EvidenceSource, now_ms: u64) -> Duty {
    let mut next = duty.clone();
    next.state = DutyState::Done;
    next.result = Some(why.to_string());
    next.retry_at_ms = None;
    next.evidence.push(Evidence {
        source,
        at_ms: now_ms,
        text: why.to_string(),
        ..Evidence::default()
    });
    next
}

/// One decision duty's step in a beat: settled as [`settled`] says, else
/// it waits.
#[must_use]
pub fn step(duty: &Duty, ledger: &Ledger, seen: &Seen) -> Step {
    match settled(duty, ledger, &seen.replied) {
        Some((why, source)) => Step::To(Box::new(done(duty, why, source, seen.now_ms))),
        None => Step::Stay,
    }
}

/// Settle every live decision duty of the project whose card was acted on
/// or whose message was answered, at once (not only on the next beat), so
/// its message stops waiting as soon as the developer acts. Returns whether
/// any changed.
pub fn settle_from_items(
    store: &DoppelStore,
    slug: &str,
    ledger: &Ledger,
    replied: &BTreeSet<u64>,
    now_ms: u64,
) -> Result<bool, StoreError> {
    let mut changed = false;
    for duty in store
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Decision)
    {
        let Some((why, source)) = settled(&duty, ledger, replied) else {
            continue;
        };
        let written = store.update_duty(slug, &duty.id, now_ms, |d| {
            if !d.state.is_live() {
                return false;
            }
            *d = done(d, why, source, now_ms);
            true
        })?;
        changed |= written.is_some_and(|d| d.state == DutyState::Done);
    }
    Ok(changed)
}

/// Trim, collapse whitespace, at most `max` characters (never splitting a
/// character).
fn clip(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= max {
        return text;
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}
