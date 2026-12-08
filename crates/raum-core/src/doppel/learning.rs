//! What doppel learns from the developer (plan 70, gap 9).
//!
//! Three things count as the developer acting themselves: what they typed to
//! their coding agents (journal prompts whose author is `typed`, read with
//! `DoppelStore::typed_prompts_since`), what they wrote to doppel (the
//! thread), and what they clicked on what doppel showed them. Clicks, and
//! what doppel or an agent did on its own, are [`Episode`]s in the
//! `episodes` table, kept by age ([`EPISODE_KEEP_MS`]). A typed prompt is
//! never copied into an episode: it stays in the journal, so muting the
//! `sessions` watch also stops doppel learning from prompts.

use std::collections::HashSet;

use super::duty::Actor;
use super::effects::{EffectState, SaidVerdict};
use super::ledger::{OpOutcome, clip, title_key};
use super::model::{
    Cited, DoppelItem, DoppelOp, DoppelOps, Episode, EpisodeKind, JournalEntry, Ledger, Lesson,
    Refusal, ThreadMessage, ThreadRole, Unlearned,
};
use super::origin::{Origin, PromptAuthor};
use super::prompt::{REFLECT_SAID_SHOWN, SaidLine};
use super::secrets::redact_text;

const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;

/// How long an episode is kept: the same window as typed prompts.
pub const EPISODE_KEEP_MS: u64 = 120 * DAY_MS;

/// At most this many episodes per project; the oldest go first.
pub const EPISODE_BACKSTOP: usize = 10_000;

/// An episode's text is clipped to this many characters.
pub const EPISODE_TEXT_MAX: usize = 1000;

/// Lessons stored per project; [`LESSONS_SHOWN`] of them go into a prompt.
pub const MAX_LESSONS: usize = 40;
pub const LESSONS_SHOWN: usize = 10;
/// A lesson's text, at most.
pub const MAX_LESSON_CHARS: usize = 200;
/// How often doppel says what it picked up.
pub const WEEKLY_MS: u64 = 7 * DAY_MS;

/// Reflection is due this soon after the developer corrected doppel, after
/// a day with [`REFLECT_MIN_ROWS`] things the developer did, or after a
/// week with anything at all.
const REFLECT_AFTER_CORRECTION_MS: u64 = HOUR_MS;
const REFLECT_MIN_ROWS: usize = 5;
const REFLECT_GAP_MS: u64 = DAY_MS;
const REFLECT_MAX_GAP_MS: u64 = 7 * DAY_MS;

/// What one reflection was shown: the only ids its ops may cite.
#[derive(Debug, Clone, Default)]
pub struct Shown {
    /// Typed prompts (`P<seq>`).
    pub prompts: Vec<JournalEntry>,
    /// The developer's messages to doppel (`S<seq>`).
    pub said: Vec<ThreadMessage>,
    /// How the developer handled doppel's reports (`E<id>`).
    pub episodes: Vec<Episode>,
}

/// One cited thing, as code checked it against what was shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Checked {
    cited: Cited,
    at_ms: u64,
    /// The developer's own words (a typed prompt or a message to doppel).
    typed: bool,
}

impl Shown {
    /// `cited`, when this run was shown it as something the developer did.
    fn check(&self, cited: Cited) -> Option<Checked> {
        let checked = |at_ms: u64, typed: bool| Checked {
            cited,
            at_ms,
            typed,
        };
        match cited {
            Cited::Prompt(seq) => self
                .prompts
                .iter()
                .find(|p| p.seq == seq && p.prompt_author() == Some(PromptAuthor::Typed))
                .map(|p| checked(p.at_ms, true)),
            Cited::Said(seq) => self
                .said
                .iter()
                .find(|m| m.seq == seq && m.role == ThreadRole::User)
                .map(|m| checked(m.at_ms, true)),
            Cited::Episode(id) => self
                .episodes
                .iter()
                .find(|e| e.id == id && e.kind == EpisodeKind::Click && e.actor == Actor::Developer)
                .map(|e| checked(e.at_ms, false)),
        }
    }
}

/// What one reflection changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LearningReport {
    /// Lessons written, rewritten or borne out again.
    pub changed: Vec<String>,
    /// Lessons dropped.
    pub dropped: Vec<String>,
    /// Ops code refused.
    pub rejected: u32,
    /// What became of each op, in order.
    pub outcomes: Vec<OpOutcome>,
}

impl LearningReport {
    #[must_use]
    pub fn changed_anything(&self) -> bool {
        !self.changed.is_empty() || !self.dropped.is_empty()
    }
}

/// Apply a reflection's ops to the lessons: `lesson` (new, or with an `id`
/// a rewrite or more of what bears it out) and `unlesson`. Every op may
/// cite only ids `shown` to that run as something the developer did, at
/// most one op touches a lesson, and what a lesson rests on decides its
/// origin: the model proposes and weighs, code checks. Ops for anything but
/// lessons are refused.
pub fn apply_learning_ops(
    ledger: &mut Ledger,
    ops: &DoppelOps,
    shown: &Shown,
    now_ms: u64,
) -> LearningReport {
    let mut report = LearningReport::default();
    let mut touched: HashSet<String> = HashSet::new();
    for (index, op) in ops.ops.iter().enumerate() {
        let kind = op.op.trim().to_ascii_lowercase();
        let id = op
            .id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(|id| id.trim_start_matches(['L', 'l']).to_string());
        let result = if id.as_ref().is_some_and(|id| touched.contains(id)) {
            Err(Refusal::Duplicate)
        } else {
            match cited(op.evidence.as_deref().unwrap_or_default(), shown) {
                Err(refusal) => Err(refusal),
                Ok(evidence) => match (kind.as_str(), id.as_deref()) {
                    ("lesson", None) => new_lesson(ledger, op, &evidence, now_ms),
                    ("lesson", Some(id)) => {
                        revise(ledger, id, op.note.as_deref(), &evidence, now_ms)
                    }
                    ("unlesson", id) => unlesson(ledger, id, &evidence, now_ms),
                    // Every other op is a look's.
                    _ => Err(Refusal::NotHere),
                },
            }
        };
        match &result {
            Ok(id) => {
                touched.insert(id.clone());
                if ledger.lessons.iter().any(|l| &l.id == id) {
                    report.changed.push(id.clone());
                } else {
                    report.dropped.push(id.clone());
                }
            }
            Err(_) => report.rejected += 1,
        }
        report.outcomes.push(OpOutcome {
            index,
            op: kind,
            result,
        });
    }
    report
}

/// The ids an op cites, each checked against what the run was shown; one
/// that was not shown refuses the whole op.
fn cited(ids: &[String], shown: &Shown) -> Result<Vec<Checked>, Refusal> {
    let mut out: Vec<Checked> = Vec::new();
    for raw in ids {
        let cited: Cited = raw.parse().map_err(|_| Refusal::NotFound)?;
        let checked = shown.check(cited).ok_or(Refusal::NotFound)?;
        if !out.iter().any(|c| c.cited == checked.cited) {
            out.push(checked);
        }
    }
    Ok(out)
}

/// Who a lesson resting on `evidence` rests on.
fn origin_of(evidence: &[Checked]) -> Origin {
    if evidence.iter().all(|c| c.typed) {
        Origin::DeveloperTyped
    } else {
        Origin::DeveloperClick
    }
}

/// When the newest of `evidence` happened.
fn newest(evidence: &[Checked]) -> u64 {
    evidence.iter().map(|c| c.at_ms).max().unwrap_or_default()
}

fn lesson_text(note: Option<&str>) -> String {
    clip(&redact_text(note.unwrap_or_default()), MAX_LESSON_CHARS)
}

/// Keep `gone` for the weekly message, the newest [`MAX_LESSONS`].
fn unlearn(ledger: &mut Ledger, gone: Unlearned) {
    ledger.unlearned.push(gone);
    let excess = ledger.unlearned.len().saturating_sub(MAX_LESSONS);
    ledger.unlearned.drain(..excess);
}

/// `lesson` without an `id`: a new one, resting on at least one thing the
/// developer did (how often is the reflection's to weigh); a `habit` only
/// on their own words.
fn new_lesson(
    ledger: &mut Ledger,
    op: &DoppelOp,
    evidence: &[Checked],
    now_ms: u64,
) -> Result<String, Refusal> {
    let text = lesson_text(op.note.as_deref());
    let kind = op.kind.as_deref().map(str::trim).unwrap_or_default();
    if text.is_empty() || !matches!(kind, "habit" | "values" | "avoids") {
        return Err(Refusal::Invalid);
    }
    if evidence.is_empty() {
        return Err(Refusal::NoEvidence);
    }
    // How they want work done is learned only from what they said.
    if kind == "habit" && !evidence.iter().all(|c| c.typed) {
        return Err(Refusal::NoEvidence);
    }
    if ledger
        .lessons
        .iter()
        .any(|l| title_key(&l.text) == title_key(&text))
    {
        return Err(Refusal::Duplicate);
    }
    if ledger.lessons.len() >= MAX_LESSONS {
        return Err(Refusal::Full);
    }
    let lesson = Lesson {
        id: ledger.fresh_id(&text, now_ms),
        text,
        kind: kind.to_string(),
        created_at_ms: now_ms,
        updated_at_ms: newest(evidence),
        origin: origin_of(evidence),
        evidence: evidence.iter().map(|c| c.cited).collect(),
    };
    let id = lesson.id.clone();
    ledger.lessons.push(lesson);
    Ok(id)
}

/// `lesson` with an `id`: more of what the developer did bears it out, and
/// with a `note` its sentence is rewritten (the old one is kept for the
/// weekly message, with what changed it). It needs at least one thing it
/// does not cite yet; a `habit` only their words. Its origin can only go
/// down: a lesson nobody can vouch for stays so.
fn revise(
    ledger: &mut Ledger,
    id: &str,
    note: Option<&str>,
    evidence: &[Checked],
    now_ms: u64,
) -> Result<String, Refusal> {
    let text = lesson_text(note);
    let at = ledger
        .lessons
        .iter()
        .position(|l| l.id == id)
        .ok_or(Refusal::NotFound)?;
    let rewrite = !text.is_empty() && title_key(&text) != title_key(&ledger.lessons[at].text);
    if rewrite
        && ledger
            .lessons
            .iter()
            .any(|l| l.id != id && title_key(&l.text) == title_key(&text))
    {
        return Err(Refusal::Duplicate);
    }
    let lesson = &mut ledger.lessons[at];
    let new: Vec<Checked> = evidence
        .iter()
        .filter(|c| !lesson.evidence.contains(&c.cited))
        .copied()
        .collect();
    if new.is_empty() || (lesson.kind == "habit" && !new.iter().all(|c| c.typed)) {
        return Err(Refusal::NoEvidence);
    }
    lesson.evidence.extend(new.iter().map(|c| c.cited));
    lesson.origin = lesson.origin.min(origin_of(&new));
    lesson.updated_at_ms = lesson.updated_at_ms.max(newest(&new));
    if !rewrite {
        return Ok(lesson.id.clone());
    }
    let old = std::mem::replace(&mut lesson.text, text);
    let id = lesson.id.clone();
    unlearn(
        ledger,
        Unlearned {
            id: id.clone(),
            text: old,
            at_ms: now_ms,
            because: new.iter().map(|c| c.cited).collect(),
        },
    );
    Ok(id)
}

/// `unlesson`: drop it. What it cites is what went against it; nothing
/// cited means nothing bore it out any more. The weekly message says which.
fn unlesson(
    ledger: &mut Ledger,
    id: Option<&str>,
    evidence: &[Checked],
    now_ms: u64,
) -> Result<String, Refusal> {
    let id = id.ok_or(Refusal::Invalid)?;
    let at = ledger
        .lessons
        .iter()
        .position(|l| l.id == id)
        .ok_or(Refusal::NotFound)?;
    let lesson = ledger.lessons.remove(at);
    unlearn(
        ledger,
        Unlearned {
            id: lesson.id.clone(),
            text: lesson.text,
            at_ms: now_ms,
            because: evidence.iter().map(|c| c.cited).collect(),
        },
    );
    Ok(lesson.id)
}

/// The weekly message: what changed in what doppel learned since
/// `since_ms`. Pure; no model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WeeklyEntry {
    pub text: String,
    /// The lessons it names: a reply to it makes the reflection due at once.
    pub lesson_ids: Vec<String>,
}

/// One lesson's text in the weekly message, at most this long.
const WEEKLY_LESSON_CHARS: usize = 160;

/// The weekly message for the week since `since_ms`, or `None` when
/// nothing was learned or taken back: what is new (a lesson written since,
/// or rewritten), with the days of what it rests on, then what was dropped
/// and why: all of [`Ledger::unlearned`], which holds only what no weekly
/// message said yet. `when` gives the time of a cited row (`None` when it
/// aged out); `day` formats a time as the chat says a day.
#[must_use]
pub fn weekly_entry(
    ledger: &Ledger,
    since_ms: u64,
    when: &dyn Fn(Cited) -> Option<u64>,
    day: &dyn Fn(u64) -> String,
) -> Option<WeeklyEntry> {
    let text = |l: &str| clip(l, WEEKLY_LESSON_CHARS);
    let typed = |c: &Cited| !matches!(c, Cited::Episode(_));
    let gone = &ledger.unlearned;
    let mut lines: Vec<String> = Vec::new();
    let mut lesson_ids: Vec<String> = Vec::new();
    for l in &ledger.lessons {
        if l.created_at_ms < since_ms && !gone.iter().any(|u| u.id == l.id) {
            continue;
        }
        let mut at: Vec<u64> = l.evidence.iter().filter_map(|c| when(*c)).collect();
        at.sort_unstable();
        let mut days: Vec<String> = Vec::new();
        for d in at.into_iter().map(day) {
            if !days.contains(&d) {
                days.push(d);
            }
        }
        let from = match (
            l.evidence.iter().any(typed),
            l.evidence.iter().any(|c| !typed(c)),
        ) {
            (true, true) => "from what you typed and how you handled my reports",
            (false, true) => "from how you handled my reports",
            _ => "from what you typed",
        };
        lines.push(if days.is_empty() {
            format!("- New: {}", text(&l.text))
        } else {
            format!("- New: {} ({from} on {})", text(&l.text), days.join(", "))
        });
        lesson_ids.push(l.id.clone());
    }
    for u in gone {
        let verb = if u.because.iter().any(typed) {
            "said"
        } else {
            "did"
        };
        let why = match u.because.iter().filter_map(|c| when(*c)).max() {
            Some(on) => format!("you {verb} otherwise on {}", day(on)),
            None if u.because.is_empty() => "nothing bore it out any more".to_string(),
            None => format!("you {verb} otherwise"),
        };
        lines.push(format!("- Dropped: {}; {why}", text(&u.text)));
        if !lesson_ids.contains(&u.id) {
            lesson_ids.push(u.id.clone());
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(WeeklyEntry {
        text: format!("What I picked up this week:\n{}", lines.join("\n")),
        lesson_ids,
    })
}

/// The developer's messages to doppel as a reflection sees them, the
/// newest [`REFLECT_SAID_SHOWN`]: each with the doppel message it answers
/// (`answered`, by seq) and the verdict the chat made of it. A verdict the
/// developer undid is not theirs any more and is left out.
pub fn said_lines(
    messages: &[ThreadMessage],
    verdicts: &[SaidVerdict],
    answered: impl Fn(u64) -> Option<String>,
) -> Vec<SaidLine> {
    let start = messages.len().saturating_sub(REFLECT_SAID_SHOWN);
    messages[start..]
        .iter()
        .filter(|m| m.role == ThreadRole::User)
        .map(|m| SaidLine {
            message: m.clone(),
            answering: m.reply_to.and_then(&answered),
            verdict: verdicts
                .iter()
                .filter(|v| v.message_seq == m.seq && v.state != EffectState::Undone)
                .max_by_key(|v| v.at_ms)
                .cloned(),
        })
        .collect()
}

/// Whether doppel should think over what the developer did:
/// `developer_since` counts their typed prompts, messages to doppel and
/// clicks since the last reflection, `corrected` whether one of their
/// messages corrected doppel, `answered_lessons` whether one answers a
/// message that names lessons (the weekly one): that is how they correct a
/// lesson, so it is due at once. Never before a failed reflection's retry
/// time.
#[must_use]
pub fn reflection_due(
    ledger: &Ledger,
    developer_since: usize,
    corrected: bool,
    answered_lessons: bool,
    now_ms: u64,
) -> bool {
    if now_ms < ledger.reflect_retry_at_ms {
        return false;
    }
    let since = now_ms.saturating_sub(ledger.last_reflect_ms);
    answered_lessons
        || (corrected && since >= REFLECT_AFTER_CORRECTION_MS)
        || (developer_since >= REFLECT_MIN_ROWS && since > REFLECT_GAP_MS)
        || (developer_since > 0 && since > REFLECT_MAX_GAP_MS)
}

/// What the developer clicked on a card, recorded against it.
#[must_use]
pub fn click_on_card(ledger: &Ledger, id: &str, verdict: &str, at_ms: u64) -> Episode {
    Episode {
        at_ms,
        kind: EpisodeKind::Click,
        actor: Actor::Developer,
        verdict: Some(verdict.to_string()),
        ..about_card(ledger, id)
    }
}

/// What the developer clicked on something that is not a card: a question
/// doppel asked, a check, a lesson.
#[must_use]
pub fn click(subject: &str, text: &str, verdict: &str, at_ms: u64) -> Episode {
    Episode {
        at_ms,
        kind: EpisodeKind::Click,
        actor: Actor::Developer,
        subject: Some(subject.to_string()),
        text: text.to_string(),
        verdict: Some(verdict.to_string()),
        ..Episode::default()
    }
}

/// What doppel, or an agent session, did on its own about a card.
#[must_use]
pub fn act_on_card(
    ledger: &Ledger,
    id: &str,
    actor: Actor,
    verdict: &str,
    session: Option<&str>,
    at_ms: u64,
) -> Episode {
    Episode {
        at_ms,
        kind: EpisodeKind::Act,
        actor,
        session: session.map(str::to_string),
        verdict: Some(verdict.to_string()),
        ..about_card(ledger, id)
    }
}

/// What doppel did on its own about something that is not a card.
#[must_use]
pub fn act(subject: &str, text: &str, verdict: &str, at_ms: u64) -> Episode {
    Episode {
        at_ms,
        kind: EpisodeKind::Act,
        actor: Actor::Doppel,
        subject: Some(subject.to_string()),
        text: text.to_string(),
        verdict: Some(verdict.to_string()),
        ..Episode::default()
    }
}

/// The card's id, category and title; only the id when it is gone.
fn about_card(ledger: &Ledger, id: &str) -> Episode {
    let item: Option<&DoppelItem> = ledger.items.iter().find(|i| i.id == id);
    Episode {
        subject: Some(id.to_string()),
        category: item.map(|i| i.category().to_string()),
        text: item.map(|i| i.title.clone()).unwrap_or_default(),
        ..Episode::default()
    }
}

#[cfg(test)]
mod tests;
