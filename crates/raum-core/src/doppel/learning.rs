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
use std::fmt::Write as _;

use super::duty::Actor;
use super::effects::{EffectState, SaidVerdict};
use super::instructions::{self, InstructionTarget};
use super::ledger::{OpOutcome, clip, title_key};
use super::model::{
    Cited, Convention, ConventionState, DoppelItem, DoppelOp, DoppelOps, Episode, EpisodeKind,
    JournalEntry, Ledger, Lesson, LessonChange, LessonScope, LessonState, Refusal, ThreadMessage,
    ThreadRole,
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
/// Changes a lesson remembers, newest last.
pub const MAX_HISTORY: usize = 12;
/// Lines proposed for instruction files kept per project.
pub const MAX_CONVENTIONS: usize = 50;
/// What a line for the instruction file needs: said this often, in this
/// many sessions, and at most one new proposal a week.
pub const CONVENTION_MIN_EPISODES: usize = 3;
pub const CONVENTION_MIN_SESSIONS: usize = 2;
pub const CONVENTION_GAP_MS: u64 = 7 * DAY_MS;
/// How long before and after a line was written down its repeats count.
pub const RECURRENCE_WINDOW_MS: u64 = 14 * DAY_MS;
/// How often doppel says what it picked up.
pub const WEEKLY_MS: u64 = 7 * DAY_MS;
/// A line for the instruction file, at most.
pub const MAX_CONVENTION_CHARS: usize = 200;

/// What a new lesson cites, at least, and what makes one confirmed.
const LESSON_MIN_CITED: usize = 2;
const CONFIRM_MIN_CITED: usize = 3;
const CONFIRM_MIN_SESSIONS: usize = 2;
/// The developer's evidence a lesson keeps the sessions of, at most.
const MAX_SESSIONS_KEPT: usize = 24;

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
    /// The instruction file a line would be written to, as the run saw it.
    /// `None`: no line may be proposed.
    pub target: Option<InstructionTarget>,
}

/// One cited thing, as code checked it against what was shown.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Checked {
    cited: Cited,
    /// The session it came from, or for what has none the day (`d<n>`).
    session: String,
    day: u64,
    at_ms: u64,
    /// The developer's own words (a typed prompt or a message to doppel).
    typed: bool,
}

impl Shown {
    /// `cited`, when this run was shown it as something the developer did.
    fn check(&self, cited: Cited) -> Option<Checked> {
        let day_key = |at: u64| format!("d{}", at / DAY_MS);
        match cited {
            Cited::Prompt(seq) => self
                .prompts
                .iter()
                .find(|p| p.seq == seq && p.prompt_author() == Some(PromptAuthor::Typed))
                .map(|p| Checked {
                    cited,
                    session: format!("s:{}", p.session),
                    day: p.at_ms / DAY_MS,
                    at_ms: p.at_ms,
                    typed: true,
                }),
            Cited::Said(seq) => self
                .said
                .iter()
                .find(|m| m.seq == seq && m.role == ThreadRole::User)
                .map(|m| Checked {
                    cited,
                    session: day_key(m.at_ms),
                    day: m.at_ms / DAY_MS,
                    at_ms: m.at_ms,
                    typed: true,
                }),
            Cited::Episode(id) => self
                .episodes
                .iter()
                .find(|e| e.id == id && e.kind == EpisodeKind::Click && e.actor == Actor::Developer)
                .map(|e| Checked {
                    cited,
                    session: e
                        .session
                        .as_ref()
                        .map_or_else(|| day_key(e.at_ms), |s| format!("s:{s}")),
                    day: e.at_ms / DAY_MS,
                    at_ms: e.at_ms,
                    typed: false,
                }),
        }
    }
}

/// What one reflection changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LearningReport {
    /// Lessons written or changed, with the state each is in now.
    pub changed: Vec<(String, LessonState)>,
    /// Lessons dropped.
    pub dropped: Vec<String>,
    /// A line proposed for the instruction file (from L4a on).
    pub proposed: Option<String>,
    /// Lines written down that the developer typed again (from L7 on).
    pub recurred: Vec<(String, Vec<Cited>)>,
    /// Ops code refused.
    pub rejected: u32,
    /// What became of each op, in order.
    pub outcomes: Vec<OpOutcome>,
}

impl LearningReport {
    #[must_use]
    pub fn changed_anything(&self) -> bool {
        !self.changed.is_empty()
            || !self.dropped.is_empty()
            || self.proposed.is_some()
            || !self.recurred.is_empty()
    }
}

/// Apply a reflection's ops to the lessons. Every op may cite only ids
/// `shown` to that run as something the developer did, at most one op
/// touches a lesson, and what a lesson rests on decides its origin and
/// state: the model proposes, code decides. Ops for anything but lessons
/// are refused.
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
        let mut recurred: Option<(String, Vec<Cited>)> = None;
        let result = if id.as_ref().is_some_and(|id| touched.contains(id)) {
            Err(Refusal::Duplicate)
        } else {
            match cited(op.evidence.as_deref().unwrap_or_default(), shown) {
                Err(refusal) => Err(refusal),
                Ok(evidence) => match kind.as_str() {
                    "lesson" => new_lesson(ledger, op, &evidence, now_ms),
                    "confirm" => confirm(ledger, id.as_deref(), &evidence, now_ms),
                    "contradict" => contradict(ledger, id.as_deref(), &evidence, now_ms),
                    "narrow" => {
                        narrow(ledger, id.as_deref(), op.note.as_deref(), &evidence, now_ms)
                    }
                    "unlesson" => unlesson(ledger, id.as_deref()),
                    "convention" => {
                        propose_convention(ledger, op, &evidence, shown.target.as_ref(), now_ms)
                    }
                    "recur" => recur(ledger, op.id.as_deref(), &evidence).map(|(cid, added)| {
                        recurred = Some((cid.clone(), added));
                        cid
                    }),
                    // Every other op is a look's.
                    _ => Err(Refusal::NotHere),
                },
            }
        };
        match &result {
            Ok(id) if kind == "convention" => report.proposed = Some(id.clone()),
            Ok(_) if kind == "recur" => {
                if let Some(id) = &id {
                    touched.insert(id.clone());
                }
                report.recurred.extend(recurred);
            }
            Ok(id) => {
                touched.insert(id.clone());
                match ledger.lessons.iter().find(|l| &l.id == id) {
                    Some(lesson) => report.changed.push((id.clone(), lesson.state)),
                    None => report.dropped.push(id.clone()),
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

/// On how many occasions (a session, or a day for what has none, on one
/// day) cited things came.
fn occasions(evidence: &[Checked]) -> usize {
    evidence
        .iter()
        .map(|c| (c.session.as_str(), c.day))
        .collect::<HashSet<_>>()
        .len()
}

/// Who a lesson resting on `evidence` rests on.
fn origin_of(evidence: &[Checked]) -> Origin {
    if evidence.iter().all(|c| c.typed) {
        Origin::DeveloperTyped
    } else {
        Origin::DeveloperClick
    }
}

fn lesson_text(note: Option<&str>) -> String {
    clip(&redact_text(note.unwrap_or_default()), MAX_LESSON_CHARS)
}

fn remember(lesson: &mut Lesson, change: LessonChange) {
    lesson.history.push(change);
    let excess = lesson.history.len().saturating_sub(MAX_HISTORY);
    lesson.history.drain(..excess);
}

fn add_sessions(lesson: &mut Lesson, evidence: &[Checked]) {
    for c in evidence {
        if !lesson.sessions.contains(&c.session) {
            lesson.sessions.push(c.session.clone());
        }
    }
    let excess = lesson.sessions.len().saturating_sub(MAX_SESSIONS_KEPT);
    lesson.sessions.drain(..excess);
}

/// `lesson`: a new candidate, resting on at least two things the developer
/// did on different occasions; a `habit` only on their own words.
fn new_lesson(
    ledger: &mut Ledger,
    op: &DoppelOp,
    evidence: &[Checked],
    now_ms: u64,
) -> Result<String, Refusal> {
    let text = lesson_text(op.note.as_deref());
    let kind = op.kind.as_deref().map(str::trim).unwrap_or_default();
    let scope = match op.mode.as_deref().map(str::trim) {
        Some("project") => LessonScope::Project,
        Some("developer") => LessonScope::Developer,
        _ => return Err(Refusal::Invalid),
    };
    if text.is_empty() || !matches!(kind, "habit" | "values" | "avoids") {
        return Err(Refusal::Invalid);
    }
    if evidence.len() < LESSON_MIN_CITED || occasions(evidence) < LESSON_MIN_CITED {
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
    let cites: Vec<Cited> = evidence.iter().map(|c| c.cited).collect();
    let mut lesson = Lesson {
        id: ledger.fresh_id(&text, now_ms),
        text: text.clone(),
        kind: kind.to_string(),
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        scope,
        state: LessonState::Candidate,
        origin: origin_of(evidence),
        evidence: cites.clone(),
        delivery_only: kind != "habit" && evidence.iter().all(|c| !c.typed),
        ..Lesson::default()
    };
    add_sessions(&mut lesson, evidence);
    remember(
        &mut lesson,
        LessonChange {
            at_ms: now_ms,
            state: LessonState::Candidate,
            text,
            evidence: cites,
        },
    );
    let id = lesson.id.clone();
    ledger.lessons.push(lesson);
    Ok(id)
}

/// The lesson `id`, and what of `evidence` it does not cite yet (at least
/// one thing).
fn lesson_and_new<'a>(
    ledger: &'a mut Ledger,
    id: Option<&str>,
    evidence: &[Checked],
) -> Result<(&'a mut Lesson, Vec<Checked>), Refusal> {
    let id = id.ok_or(Refusal::Invalid)?;
    let lesson = ledger
        .lessons
        .iter_mut()
        .find(|l| l.id == id)
        .ok_or(Refusal::NotFound)?;
    let new: Vec<Checked> = evidence
        .iter()
        .filter(|c| !lesson.evidence.contains(&c.cited) && !lesson.against.contains(&c.cited))
        .cloned()
        .collect();
    if new.is_empty() {
        return Err(Refusal::NoEvidence);
    }
    Ok((lesson, new))
}

/// `confirm`: more evidence for it. Confirmed once it cites three things
/// across two sessions (unless contradicted). Its origin can only go down:
/// a lesson nobody can vouch for stays so until the developer keeps it.
fn confirm(
    ledger: &mut Ledger,
    id: Option<&str>,
    evidence: &[Checked],
    now_ms: u64,
) -> Result<String, Refusal> {
    let (lesson, new) = lesson_and_new(ledger, id, evidence)?;
    if lesson.kind == "habit" && !new.iter().all(|c| c.typed) {
        return Err(Refusal::NoEvidence);
    }
    lesson.evidence.extend(new.iter().map(|c| c.cited));
    add_sessions(lesson, &new);
    lesson.origin = lesson.origin.min(origin_of(&new));
    lesson.delivery_only &= new.iter().all(|c| !c.typed);
    // A contradiction stands until the lesson is narrowed or forgotten.
    if lesson.state != LessonState::Contradicted
        && lesson.evidence.len() >= CONFIRM_MIN_CITED
        && lesson.sessions.len() >= CONFIRM_MIN_SESSIONS
    {
        lesson.state = LessonState::Confirmed;
    }
    lesson.updated_at_ms = now_ms;
    let change = LessonChange {
        at_ms: now_ms,
        state: lesson.state,
        text: lesson.text.clone(),
        evidence: new.iter().map(|c| c.cited).collect(),
    };
    remember(lesson, change);
    Ok(lesson.id.clone())
}

/// `contradict`: something the developer did goes against it. It reaches
/// no run from now on and is listed in the next weekly message.
fn contradict(
    ledger: &mut Ledger,
    id: Option<&str>,
    evidence: &[Checked],
    now_ms: u64,
) -> Result<String, Refusal> {
    let (lesson, new) = lesson_and_new(ledger, id, evidence)?;
    lesson.against.extend(new.iter().map(|c| c.cited));
    lesson.state = LessonState::Contradicted;
    lesson.updated_at_ms = now_ms;
    let change = LessonChange {
        at_ms: now_ms,
        state: LessonState::Contradicted,
        text: lesson.text.clone(),
        evidence: new.iter().map(|c| c.cited).collect(),
    };
    remember(lesson, change);
    Ok(lesson.id.clone())
}

/// `narrow`: only true in part. The new text needs new evidence; the old
/// one stays in its history.
fn narrow(
    ledger: &mut Ledger,
    id: Option<&str>,
    note: Option<&str>,
    evidence: &[Checked],
    now_ms: u64,
) -> Result<String, Refusal> {
    let text = lesson_text(note);
    if text.is_empty() {
        return Err(Refusal::Invalid);
    }
    let taken = ledger
        .lessons
        .iter()
        .any(|l| Some(l.id.as_str()) != id && title_key(&l.text) == title_key(&text));
    if taken {
        return Err(Refusal::Duplicate);
    }
    let (lesson, new) = lesson_and_new(ledger, id, evidence)?;
    if title_key(&lesson.text) == title_key(&text) {
        return Err(Refusal::Duplicate);
    }
    if lesson.kind == "habit" && !new.iter().all(|c| c.typed) {
        return Err(Refusal::NoEvidence);
    }
    // A lesson from before history was kept: its old text first.
    if lesson.history.is_empty() {
        let change = LessonChange {
            at_ms: lesson.created_at_ms,
            state: lesson.state,
            text: lesson.text.clone(),
            evidence: lesson.evidence.clone(),
        };
        remember(lesson, change);
    }
    lesson.text.clone_from(&text);
    lesson.evidence.extend(new.iter().map(|c| c.cited));
    add_sessions(lesson, &new);
    lesson.origin = lesson.origin.min(origin_of(&new));
    lesson.delivery_only &= new.iter().all(|c| !c.typed);
    lesson.state = LessonState::Narrowed;
    lesson.updated_at_ms = now_ms;
    remember(
        lesson,
        LessonChange {
            at_ms: now_ms,
            state: LessonState::Narrowed,
            text,
            evidence: new.iter().map(|c| c.cited).collect(),
        },
    );
    Ok(lesson.id.clone())
}

/// `unlesson`: drop one nothing supports any more; never one the developer
/// kept.
fn unlesson(ledger: &mut Ledger, id: Option<&str>) -> Result<String, Refusal> {
    let id = id.ok_or(Refusal::Invalid)?;
    let lesson = ledger
        .lessons
        .iter()
        .find(|l| l.id == id)
        .ok_or(Refusal::NotFound)?;
    if lesson.kept_at_ms > 0 {
        return Err(Refusal::Protected);
    }
    let id = lesson.id.clone();
    ledger.lessons.retain(|l| l.id != id);
    Ok(id)
}

/// `convention`: a line for the project's instruction file, proposed in the
/// chat (code asks; nothing is written before the developer's Allow). Only
/// on the developer's own words: at least [`CONVENTION_MIN_EPISODES`] typed
/// prompts or messages from [`CONVENTION_MIN_SESSIONS`] sessions, a line the
/// file does not say yet, never one they said no to, one open proposal at a
/// time and at most one a week.
fn propose_convention(
    ledger: &mut Ledger,
    op: &DoppelOp,
    evidence: &[Checked],
    target: Option<&InstructionTarget>,
    now_ms: u64,
) -> Result<String, Refusal> {
    let target = target.ok_or(Refusal::NotHere)?;
    let line = convention_line(op.note.as_deref());
    if line.is_empty() {
        return Err(Refusal::Invalid);
    }
    let scope = match op.mode.as_deref().map(str::trim) {
        Some("project") => LessonScope::Project,
        Some("developer") => LessonScope::Developer,
        _ => return Err(Refusal::Invalid),
    };
    let sessions: HashSet<&str> = evidence.iter().map(|c| c.session.as_str()).collect();
    if evidence.len() < CONVENTION_MIN_EPISODES
        || sessions.len() < CONVENTION_MIN_SESSIONS
        || !evidence.iter().all(|c| c.typed)
    {
        return Err(Refusal::NoEvidence);
    }
    if instructions::already_written(&target.text, &line) {
        return Err(Refusal::Duplicate);
    }
    let key = instructions::normalized(&line);
    if let Some(same) = ledger
        .conventions
        .iter()
        .find(|c| instructions::normalized(&c.line) == key)
    {
        return Err(if same.state == ConventionState::Declined {
            Refusal::TurnedDown
        } else {
            Refusal::Duplicate
        });
    }
    let open = ledger.conventions.iter().any(|c| {
        matches!(
            c.state,
            ConventionState::Proposed | ConventionState::Accepted
        ) || now_ms.saturating_sub(c.created_at_ms) < CONVENTION_GAP_MS
    });
    if open {
        return Err(Refusal::Full);
    }
    let mut cited: Vec<&Checked> = evidence.iter().collect();
    cited.sort_by_key(|c| c.at_ms);
    let since = now_ms.saturating_sub(RECURRENCE_WINDOW_MS);
    let convention = Convention {
        id: ledger.fresh_id(&line, now_ms),
        line,
        scope,
        target: target.path.clone(),
        evidence: cited.iter().map(|c| c.cited).collect(),
        evidence_at_ms: cited.iter().map(|c| c.at_ms).collect(),
        unseen_by: target.unseen_by.clone(),
        state: ConventionState::Proposed,
        repeats_before: u32::try_from(cited.iter().filter(|c| c.at_ms >= since).count())
            .unwrap_or(u32::MAX),
        created_at_ms: now_ms,
        ..Convention::default()
    };
    let id = convention.id.clone();
    ledger.conventions.push(convention);
    trim_conventions(ledger);
    Ok(id)
}

/// A proposed line as it is kept: one line, redacted, no leading bullet, at
/// most [`MAX_CONVENTION_CHARS`].
fn convention_line(note: Option<&str>) -> String {
    clip(
        &instructions::one_line(&redact_text(note.unwrap_or_default())),
        MAX_CONVENTION_CHARS,
    )
}

/// At most [`MAX_CONVENTIONS`]: the closed ones go first, oldest first
/// (failed, then taken out, then declined, so a line the developer said no
/// to is remembered longest).
fn trim_conventions(ledger: &mut Ledger) {
    for state in [
        ConventionState::Failed,
        ConventionState::Reverted,
        ConventionState::Declined,
    ] {
        while ledger.conventions.len() > MAX_CONVENTIONS {
            let Some(at) = ledger.conventions.iter().position(|c| c.state == state) else {
                break;
            };
            ledger.conventions.remove(at);
        }
    }
}

/// The question under a proposed line (plan 70 §3.1), exact.
#[must_use]
pub fn convention_question(c: &Convention, now_ms: u64, offset_min: i32) -> String {
    use crate::usage::time::short_day_label;
    if c.developer.is_some() {
        return developer::developer_question(c);
    }
    let mut days: Vec<String> = Vec::new();
    for at in &c.evidence_at_ms {
        let day = short_day_label(
            i64::try_from(*at).unwrap_or(i64::MAX),
            i64::try_from(now_ms).unwrap_or(i64::MAX),
            offset_min,
        );
        if !days.contains(&day) {
            days.push(day);
        }
    }
    let line = c.line.trim();
    let line = line.strip_suffix('.').unwrap_or(line);
    let mut q = format!(
        "Write this down for your agents? You told them this {} times ({}): \"{line}\". I'd add \
         it to {} with a pull request that changes only that line.",
        c.evidence.len(),
        days.join(", "),
        c.target
    );
    if !c.unseen_by.is_empty() {
        let names: Vec<&str> = c
            .unseen_by
            .iter()
            .map(|k| crate::session_ref::kind_label(*k))
            .collect();
        let _ = write!(q, " {} won't read it there.", names.join(" and "));
    }
    q
}

/// The proposed line waiting for the developer's answer, if any.
#[must_use]
pub fn proposed_convention(ledger: &Ledger) -> Option<&Convention> {
    ledger
        .conventions
        .iter()
        .find(|c| c.state == ConventionState::Proposed)
}

/// The developer's answer to the proposed line `id`: Allow accepts it (the
/// commit is made next), Not this one declines it for good. `Err` when
/// there is no such proposal waiting.
pub fn answer_convention(
    ledger: &mut Ledger,
    id: &str,
    allow: bool,
    now_ms: u64,
) -> Result<Convention, Refusal> {
    let id = convention_id(id);
    let c = ledger
        .conventions
        .iter_mut()
        .find(|c| c.id == id)
        .ok_or(Refusal::NotFound)?;
    if c.state != ConventionState::Proposed {
        return Err(Refusal::WrongState);
    }
    c.state = if allow {
        ConventionState::Accepted
    } else {
        ConventionState::Declined
    };
    c.answered_at_ms = now_ms;
    Ok(c.clone())
}

/// A convention's id as written: `C<id>`, or the bare 6 hex characters
/// (which may themselves start with `c`).
fn convention_id(raw: &str) -> &str {
    let raw = raw.trim();
    if let Some(id) = raw.strip_prefix('C') {
        return id;
    }
    match raw.strip_prefix('c') {
        Some(id) if raw.len() == 7 => id,
        _ => raw,
    }
}

/// `recur`: the developer typed again what a line already in the file says.
/// Only for a line that was merged, only their own typed prompts, and only
/// ones from the [`RECURRENCE_WINDOW_MS`] after the merge (the same window
/// `sessions_after` counts); what is already counted is not counted twice.
/// The line's id and the prompts it adds.
fn recur(
    ledger: &mut Ledger,
    raw_id: Option<&str>,
    evidence: &[Checked],
) -> Result<(String, Vec<Cited>), Refusal> {
    let id = convention_id(raw_id.ok_or(Refusal::Invalid)?);
    let c = ledger
        .conventions
        .iter_mut()
        .find(|c| c.id == id)
        .ok_or(Refusal::NotFound)?;
    if c.state != ConventionState::Merged || c.merged_at_ms == 0 {
        return Err(Refusal::WrongState);
    }
    if evidence.is_empty()
        || !evidence
            .iter()
            .all(|e| matches!(e.cited, Cited::Prompt(_)) && e.typed)
    {
        return Err(Refusal::NoEvidence);
    }
    let end = c.merged_at_ms + RECURRENCE_WINDOW_MS;
    if !evidence
        .iter()
        .all(|e| e.at_ms > c.merged_at_ms && e.at_ms <= end)
    {
        return Err(Refusal::NoEvidence);
    }
    let added: Vec<Cited> = evidence
        .iter()
        .map(|e| e.cited)
        .filter(|cited| !c.repeats_after.contains(cited))
        .collect();
    if added.is_empty() {
        return Err(Refusal::Duplicate);
    }
    c.repeats_after.extend(added.iter().copied());
    Ok((c.id.clone(), added))
}

/// How many sessions the developer typed a prompt in during the
/// [`RECURRENCE_WINDOW_MS`] after `merged_at_ms`: how many chances they had
/// to repeat a line, the weekly message's denominator. Prompts nobody can
/// say the developer typed are not counted.
#[must_use]
pub fn sessions_after(prompts: &[JournalEntry], merged_at_ms: u64) -> u32 {
    if merged_at_ms == 0 {
        return 0;
    }
    let end = merged_at_ms + RECURRENCE_WINDOW_MS;
    let sessions: HashSet<&str> = prompts
        .iter()
        .filter(|p| {
            p.prompt_author() == Some(PromptAuthor::Typed)
                && p.at_ms > merged_at_ms
                && p.at_ms <= end
        })
        .map(|p| p.session.as_str())
        .collect();
    u32::try_from(sessions.len()).unwrap_or(u32::MAX)
}

/// The merged lines whose `sessions_after` may still grow (merged less than
/// [`RECURRENCE_WINDOW_MS`] plus a day ago), with when they were merged.
#[must_use]
pub fn counting_sessions(ledger: &Ledger, now_ms: u64) -> Vec<(String, u64)> {
    ledger
        .conventions
        .iter()
        .filter(|c| {
            c.state == ConventionState::Merged
                && c.developer.is_none()
                && c.merged_at_ms > 0
                && now_ms <= c.merged_at_ms + RECURRENCE_WINDOW_MS + DAY_MS
        })
        .map(|c| (c.id.clone(), c.merged_at_ms))
        .collect()
}

/// Set a merged line's `sessions_after` (code counts it; it only grows).
pub fn note_sessions_after(ledger: &mut Ledger, id: &str, sessions: u32) -> bool {
    ledger
        .conventions
        .iter_mut()
        .find(|c| c.id == id && c.state == ConventionState::Merged)
        .is_some_and(|c| {
            let grew = sessions > c.sessions_after;
            c.sessions_after = c.sessions_after.max(sessions);
            grew
        })
}

/// A merged line found gone from the default branch: `Reverted`. Only a
/// `Merged` one changes.
pub fn mark_reverted(ledger: &mut Ledger, id: &str) -> bool {
    ledger
        .conventions
        .iter_mut()
        .find(|c| c.id == id && c.state == ConventionState::Merged)
        .is_some_and(|c| {
            c.state = ConventionState::Reverted;
            true
        })
}

/// The branches of lines raum committed whose pull request is still to
/// come or still open (one `gh` lookup each per beat), newest first, at
/// most `max`.
#[must_use]
pub fn awaited_convention_branches(ledger: &Ledger, max: usize) -> Vec<String> {
    let mut waiting: Vec<&Convention> = ledger
        .conventions
        .iter()
        .filter(|c| {
            matches!(
                c.state,
                ConventionState::Accepted | ConventionState::Opened | ConventionState::Failed
            ) && c.branch.is_some()
                && c.pr.as_ref().is_none_or(|pr| pr.state == "open")
        })
        .collect();
    waiting.sort_by_key(|c| std::cmp::Reverse(c.answered_at_ms));
    waiting
        .into_iter()
        .filter_map(|c| c.branch.clone())
        .take(max)
        .collect()
}

/// Take note of the pull requests on the branches of lines raum committed:
/// merged is `Merged` (the line is in the file the agents read), closed
/// without merging is `Declined` (never proposed again), an open one seen
/// for a line left to the developer is `Opened`. Returns what to tell them.
pub fn note_convention_prs(
    ledger: &mut Ledger,
    prs: &[(String, super::model::FixPr)],
    now_ms: u64,
) -> Vec<String> {
    let mut told = Vec::new();
    for (branch, pr) in prs {
        let Some(c) = ledger.conventions.iter_mut().find(|c| {
            c.branch.as_deref() == Some(branch.as_str())
                && matches!(
                    c.state,
                    ConventionState::Accepted | ConventionState::Opened | ConventionState::Failed
                )
        }) else {
            continue;
        };
        if c.pr.as_ref() == Some(pr) {
            continue;
        }
        c.pr = Some(pr.clone());
        match pr.state.as_str() {
            "merged" => {
                c.state = ConventionState::Merged;
                c.merged_at_ms = now_ms;
                told.push(format!(
                    "Pull request #{} was merged: your agents now read \"{}\" in {}.",
                    pr.number, c.line, c.target
                ));
            }
            "closed" => {
                c.state = ConventionState::Declined;
                told.push(format!(
                    "Pull request #{} with the line \"{}\" was closed without merging. I won't \
                     propose it again.",
                    pr.number, c.line
                ));
            }
            _ => c.state = ConventionState::Opened,
        }
    }
    told
}

/// What doppel learned and wrote down in a project so far, counted by code
/// (plan 70 §3.1): the weekly message's last lines. Not shown in the
/// project's settings, whose rows are a name and a control.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LearningCounts {
    /// Lines proposed for the instruction file.
    pub proposed: u32,
    /// Merged and not taken out.
    pub added: u32,
    pub declined: u32,
    pub reverted: u32,
    /// Lessons the developer kept.
    pub kept: u32,
    /// Lessons the developer deleted (their Forget clicks).
    pub deleted: u32,
    /// Lessons held now and deleted.
    pub created: u32,
    /// Changes from the chat the developer undid, of `receipts`.
    pub undone: u32,
    pub receipts: u32,
}

/// [`LearningCounts`] of `ledger`, with the developer's Forget clicks and
/// `(applied, undone)` changes from the chat, which live in the store.
#[must_use]
pub fn counts(ledger: &Ledger, deleted: u32, receipts: (u32, u32)) -> LearningCounts {
    let lines = |state: ConventionState| {
        u32::try_from(
            ledger
                .conventions
                .iter()
                .filter(|c| c.state == state)
                .count(),
        )
        .unwrap_or(u32::MAX)
    };
    let held = u32::try_from(ledger.lessons.len()).unwrap_or(u32::MAX);
    LearningCounts {
        proposed: u32::try_from(ledger.conventions.len()).unwrap_or(u32::MAX),
        added: lines(ConventionState::Merged),
        declined: lines(ConventionState::Declined),
        reverted: lines(ConventionState::Reverted),
        kept: u32::try_from(ledger.lessons.iter().filter(|l| l.kept_at_ms > 0).count())
            .unwrap_or(u32::MAX),
        deleted,
        created: held.saturating_add(deleted),
        undone: receipts.1,
        receipts: receipts.0,
    }
}

/// The weekly message: what changed in what doppel learned since
/// `since_ms`, and the counts. Pure; no model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WeeklyEntry {
    pub text: String,
    /// The lessons it names, in the order of its menu.
    pub lesson_ids: Vec<String>,
    pub convention_ids: Vec<String>,
}

/// One lesson's text in the weekly message, at most this long.
const WEEKLY_LESSON_CHARS: usize = 160;

/// The weekly message for the week since `since_ms`, or `None` when no
/// lesson was learned, confirmed, narrowed or dropped and no line was
/// added. `when` gives the time of a cited row (`None` when it aged out);
/// `day` formats a time as the chat says a day.
#[must_use]
pub fn weekly_entry(
    ledger: &Ledger,
    since_ms: u64,
    counts: &LearningCounts,
    when: &dyn Fn(Cited) -> Option<u64>,
    day: &dyn Fn(u64) -> String,
) -> Option<WeeklyEntry> {
    let text = |l: &str| clip(l, WEEKLY_LESSON_CHARS);
    let days_of = |cited: &[Cited]| {
        let mut ms: Vec<u64> = cited.iter().filter_map(|c| when(*c)).collect();
        ms.sort_unstable();
        let mut out: Vec<String> = Vec::new();
        for at in ms {
            let d = day(at);
            if !out.contains(&d) {
                out.push(d);
            }
        }
        out
    };
    let mut lines: Vec<String> = Vec::new();
    let mut lesson_ids: Vec<String> = Vec::new();
    let mut name = |id: &str| {
        if !lesson_ids.iter().any(|x| x == id) {
            lesson_ids.push(id.to_string());
        }
    };
    for l in &ledger.lessons {
        let this_week: Vec<&LessonChange> =
            l.history.iter().filter(|c| c.at_ms >= since_ms).collect();
        let new = l.created_at_ms >= since_ms;
        match l.state {
            LessonState::Candidate if new => {
                let days = days_of(&l.evidence);
                let from = if l.delivery_only {
                    "from how you handled my reports"
                } else {
                    "from what you typed"
                };
                lines.push(if days.is_empty() {
                    format!("- New, not confirmed yet: {}", text(&l.text))
                } else {
                    format!(
                        "- New, not confirmed yet: {} ({from} on {})",
                        text(&l.text),
                        days.join(", ")
                    )
                });
                name(&l.id);
            }
            LessonState::Confirmed
                if l.kept_at_ms < since_ms
                    && this_week.iter().any(|c| c.state == LessonState::Confirmed)
                    && l.history
                        .iter()
                        .filter(|c| c.at_ms < since_ms)
                        .all(|c| c.state != LessonState::Confirmed) =>
            {
                lines.push(format!("- Confirmed: {}", text(&l.text)));
                name(&l.id);
            }
            LessonState::Narrowed => {
                let Some(at) = l
                    .history
                    .iter()
                    .rposition(|c| c.state == LessonState::Narrowed && c.at_ms >= since_ms)
                else {
                    continue;
                };
                let was = l.history[..at]
                    .iter()
                    .rev()
                    .find(|c| c.text != l.history[at].text)
                    .map(|c| c.text.clone());
                lines.push(match was {
                    Some(was) => format!("- Narrowed: {} (was: {})", text(&l.text), text(&was)),
                    None => format!("- Narrowed: {}", text(&l.text)),
                });
                name(&l.id);
            }
            LessonState::Contradicted => {
                let Some(change) = this_week
                    .iter()
                    .rev()
                    .find(|c| c.state == LessonState::Contradicted)
                else {
                    continue;
                };
                let on = change
                    .evidence
                    .iter()
                    .filter_map(|c| when(*c))
                    .max()
                    .unwrap_or(change.at_ms);
                lines.push(format!(
                    "- Dropped: {}; you said otherwise on {}",
                    text(&l.text),
                    day(on)
                ));
                name(&l.id);
            }
            _ => {}
        }
    }
    // What this week's shadow run found (plan 70 L8), counted by code.
    for l in &ledger.lessons {
        if l.credit.checked == 0 || l.credit.last_ms < since_ms {
            continue;
        }
        lines.push(format!(
            "- Tested: {}. I ran {} looks again without it, and {} decided differently.",
            text(&l.text).trim_end_matches('.'),
            l.credit.checked,
            l.credit.differed
        ));
        name(&l.id);
    }
    let mut convention_ids = Vec::new();
    let mut added_this_week = false;
    for c in &ledger.conventions {
        // A line in the developer's own files was said when it was written.
        if c.state != ConventionState::Merged
            || c.developer.is_some()
            || c.merged_at_ms == 0
            || c.merged_at_ms + RECURRENCE_WINDOW_MS < since_ms
        {
            continue;
        }
        added_this_week |= c.merged_at_ms >= since_ms;
        let head = format!(
            "- \"{}\" is in {} since {}",
            c.line.trim().trim_end_matches('.'),
            c.target,
            day(c.merged_at_ms)
        );
        lines.push(if c.sessions_after == 0 {
            format!("{head}; no sessions since, so it is untested.")
        } else {
            format!(
                "{head}. Since then you typed it again {} times in {} sessions; in the two weeks \
                 before, {} times. Which of your prompts repeat it is doppel's judgment.",
                c.repeats_after.len(),
                c.sessions_after,
                c.repeats_before
            )
        });
        convention_ids.push(c.id.clone());
    }
    if lesson_ids.is_empty() && !added_this_week {
        return None;
    }
    let mut out = String::from("What I picked up this week:\n");
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    let _ = write!(
        out,
        "So far here: {} lines written down, {} you said no to, {} taken out again;\n{} lessons \
         you kept, {} you deleted; {} of {} changes you undid.",
        counts.added,
        counts.declined,
        counts.reverted,
        counts.kept,
        counts.deleted,
        counts.undone,
        counts.receipts
    );
    Some(WeeklyEntry {
        text: out,
        lesson_ids,
        convention_ids,
    })
}

/// The developer's Keep on lesson `id`: confirmed and kept, so it holds
/// whatever it rested on. `false` when there is no such lesson.
pub fn keep_lesson(ledger: &mut Ledger, id: &str, now_ms: u64) -> bool {
    let Some(lesson) = ledger.lessons.iter_mut().find(|l| l.id == id) else {
        return false;
    };
    lesson.kept_at_ms = now_ms;
    lesson.state = LessonState::Confirmed;
    lesson.updated_at_ms = now_ms;
    let change = LessonChange {
        at_ms: now_ms,
        state: LessonState::Confirmed,
        text: lesson.text.clone(),
        evidence: Vec::new(),
    };
    remember(lesson, change);
    true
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
/// messages corrected doppel. Never before a failed reflection's retry
/// time.
#[must_use]
pub fn reflection_due(
    ledger: &Ledger,
    developer_since: usize,
    corrected: bool,
    now_ms: u64,
) -> bool {
    if now_ms < ledger.reflect_retry_at_ms {
        return false;
    }
    let since = now_ms.saturating_sub(ledger.last_reflect_ms);
    (corrected && since >= REFLECT_AFTER_CORRECTION_MS)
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

pub mod developer;
pub mod shadow;

#[cfg(test)]
mod tests;
