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

use serde::{Deserialize, Serialize};

use super::duty::Actor;
use super::effects::{EffectState, SaidVerdict, looks_pasted};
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

// ---- Reply detail (enable-proactive-doppel, task 4.7) -------------------
//
// How much detail doppel's replies and investigation handoffs carry. It is
// learned per project from the owner's own remarks ("keep the replies
// short"), recognised by a fixed grammar in code, never from a lesson's
// text or a model's reading. The one thing that may travel to other
// projects is the owner's own choice of [`ReplyDetail`], stored as that
// enum alone: no remark, id, lesson or project material goes with it. A
// project's own choice wins over it, and a remark in a project corrects
// whatever applies there at once. It changes how a reply is written, never
// what doppel may do or which decision it must ask for.

/// How much detail the owner wants in doppel's replies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyDetail {
    /// The answer or diagnosis first and short; evidence linked apart.
    Concise,
    /// The reasoning and evidence behind each step.
    Detailed,
}

impl ReplyDetail {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Concise => "concise",
            Self::Detailed => "detailed",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "concise" => Some(Self::Concise),
            "detailed" => Some(Self::Detailed),
            _ => None,
        }
    }

    /// In words, for the owner.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Concise => "concise replies",
            Self::Detailed => "detailed replies",
        }
    }

    /// The line a prompt carries for it: fixed text, the same in every
    /// project, so nothing of where the choice was made reaches it.
    #[must_use]
    pub fn directive(self) -> &'static str {
        match self {
            Self::Concise => super::prompts::block!(REPLY_DETAIL, "concise"),
            Self::Detailed => super::prompts::block!(REPLY_DETAIL, "detailed"),
        }
    }
}

/// Words that make a remark about doppel's replies, not about the work.
const REPLY_NOUNS: &[&str] = &[
    "reply",
    "replies",
    "answer",
    "answers",
    "response",
    "responses",
    "message",
    "messages",
    "handoff",
    "handoffs",
    "summary",
    "summaries",
    "diagnosis",
    "diagnoses",
    "report",
    "reports",
    "explanation",
    "explanations",
];
/// Remarks about replies that need no noun.
const CONCISE_ALONE: &[&str] = &[
    "be brief",
    "be concise",
    "keep it short",
    "keep it brief",
    "keep it shorter",
    "tl;dr",
    "tldr",
];
const DETAILED_ALONE: &[&str] = &[
    "go into more detail",
    "explain in more detail",
    "be more detailed",
    "be more thorough",
];
/// With a reply noun, these say which way.
const CONCISE_WORDS: &[&str] = &[
    "shorter",
    "short",
    "brief",
    "briefer",
    "concise",
    "terse",
    "too long",
    "less detail",
    "fewer details",
];
const DETAILED_WORDS: &[&str] = &[
    "more detail",
    "more details",
    "detailed",
    "longer",
    "in depth",
    "in more depth",
    "thorough",
    "too short",
    "too brief",
    "too terse",
    "explain more",
    "elaborate",
];
/// A remark with one of these is not counted: "don't be brief" is no
/// remark code can read safely.
const NEGATIONS: &[&str] = &[
    "not", "don't", "dont", "never", "no", "doesn't", "isn't", "aren't", "wasn't", "won't", "nor",
];
/// A remark about replies is a short message of its own.
const REPLY_REMARK_CHARS: usize = 160;
/// Remarks in a row the same way before they are a habit: one remark is
/// not a lesson.
pub const HABIT_AFTER: usize = 2;

/// Lowercase words separated by single spaces, padded with a space on
/// both ends so a phrase is matched as whole words.
fn normalized(text: &str) -> String {
    let mapped: String = text
        .to_lowercase()
        .chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' => '\'',
            c if c.is_alphanumeric() || c == '\'' || c == ';' => c,
            _ => ' ',
        })
        .collect();
    format!(
        " {} ",
        mapped.split_whitespace().collect::<Vec<_>>().join(" ")
    )
}

fn has_phrase(normalized: &str, phrase: &str) -> bool {
    normalized.contains(&format!(" {phrase} "))
}

/// Which way one of the owner's own remarks asks doppel's replies to go,
/// read by a fixed grammar: a short message, no question, nothing pasted,
/// no negation, and either a remark that needs no noun ("be brief") or a
/// reply noun with a word that says which way ("your answers are too
/// long"). Anything ambiguous is `None`.
#[must_use]
pub fn reply_detail_in(text: &str) -> Option<ReplyDetail> {
    let text = text.trim();
    if text.is_empty()
        || text.chars().count() > REPLY_REMARK_CHARS
        || text.contains('?')
        || looks_pasted(text)
    {
        return None;
    }
    let words = normalized(text);
    if NEGATIONS.iter().any(|n| has_phrase(&words, n)) {
        return None;
    }
    let about_replies = REPLY_NOUNS.iter().any(|n| has_phrase(&words, n));
    let detailed = DETAILED_ALONE.iter().any(|p| has_phrase(&words, p))
        || (about_replies && DETAILED_WORDS.iter().any(|p| has_phrase(&words, p)));
    // "too short" asks for more: its words do not also count as concise.
    let rest = DETAILED_WORDS
        .iter()
        .fold(words.clone(), |t, p| t.replace(&format!(" {p} "), " | "));
    let concise = CONCISE_ALONE.iter().any(|p| has_phrase(&words, p))
        || (about_replies && CONCISE_WORDS.iter().any(|p| has_phrase(&rest, p)));
    match (concise, detailed) {
        (true, false) => Some(ReplyDetail::Concise),
        (false, true) => Some(ReplyDetail::Detailed),
        _ => None,
    }
}

/// One remark of the owner's about reply detail, by id and date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplyRequest {
    /// Their message to doppel (`S<seq>`) or a prompt they typed (`P<seq>`).
    pub cited: Cited,
    pub at_ms: u64,
    pub detail: ReplyDetail,
}

/// The owner's remarks about reply detail in one project, oldest first:
/// what they wrote to doppel there (not to every project), and, only while
/// doppel may learn from their sessions (`sessions_on`), what they typed to
/// their agents themselves. Pasted text and anything not theirs never
/// counts.
#[must_use]
pub fn reply_requests(
    said: &[ThreadMessage],
    prompts: &[JournalEntry],
    sessions_on: bool,
) -> Vec<ReplyRequest> {
    let mut out: Vec<ReplyRequest> = said
        .iter()
        .filter(|m| m.role == ThreadRole::User && m.scope.is_project())
        .filter_map(|m| {
            reply_detail_in(&m.text).map(|detail| ReplyRequest {
                cited: Cited::Said(m.seq),
                at_ms: m.at_ms,
                detail,
            })
        })
        .collect();
    if sessions_on {
        out.extend(
            prompts
                .iter()
                .filter(|p| p.prompt_author() == Some(PromptAuthor::Typed) && !p.outside)
                .filter_map(|p| {
                    reply_detail_in(&p.text).map(|detail| ReplyRequest {
                        cited: Cited::Prompt(p.seq),
                        at_ms: p.at_ms,
                        detail,
                    })
                }),
        );
    }
    out.sort_by_key(|r| (r.at_ms, r.cited));
    out
}

/// Why a project's own reply detail is what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalKind {
    /// Remarks in a row the same way ([`HABIT_AFTER`]).
    Habit,
    /// One remark against what applied: the owner's words win at once.
    Correction,
}

/// What a project's own remarks settle, with the remarks behind it (the
/// owner can inspect them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalReply {
    pub detail: ReplyDetail,
    pub kind: LocalKind,
    pub evidence: Vec<Cited>,
    pub at_ms: u64,
}

/// A project's reply detail from its remarks after `forgotten_before_ms`
/// (what the owner said to forget never counts again): [`HABIT_AFTER`]
/// remarks in a row the same way make a habit; a single remark against
/// what applies (the project's habit, else the `shared` choice) corrects
/// it at once. One remark with nothing to correct is not a habit.
#[must_use]
pub fn local_reply(
    requests: &[ReplyRequest],
    forgotten_before_ms: u64,
    shared: Option<ReplyDetail>,
) -> Option<LocalReply> {
    let mut sorted: Vec<&ReplyRequest> = requests
        .iter()
        .filter(|r| r.at_ms > forgotten_before_ms)
        .collect();
    sorted.sort_by_key(|r| (r.at_ms, r.cited));
    let mut local: Option<LocalReply> = None;
    let mut run: Vec<&ReplyRequest> = Vec::new();
    for r in sorted {
        if run.last().is_some_and(|last| last.detail != r.detail) {
            run.clear();
        }
        run.push(r);
        let in_force = local.as_ref().map(|l| l.detail).or(shared);
        if run.len() >= HABIT_AFTER {
            local = Some(LocalReply {
                detail: r.detail,
                kind: LocalKind::Habit,
                evidence: run.iter().map(|r| r.cited).collect(),
                at_ms: r.at_ms,
            });
        } else if in_force.is_some_and(|d| d != r.detail) {
            local = Some(LocalReply {
                detail: r.detail,
                kind: LocalKind::Correction,
                evidence: vec![r.cited],
                at_ms: r.at_ms,
            });
        }
    }
    local
}

/// What one project stores about its reply detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReplyChoice {
    /// The owner's own choice for this project: wins over everything.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<ReplyDetail>,
    /// Remarks at or before this were forgotten.
    pub forgotten_before_ms: u64,
}

/// Where the reply detail in force comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplySource {
    /// The owner chose it for this project.
    Project,
    /// The project's habit.
    Habit,
    /// The owner's latest remark in this project.
    Correction,
    /// The owner's choice for every project.
    Shared,
}

/// The reply detail in force in one project: its own choice, else what its
/// remarks settle, else the owner's choice for every project, else none.
#[must_use]
pub fn effective_reply(
    choice: &ReplyChoice,
    local: Option<&LocalReply>,
    shared: Option<ReplyDetail>,
) -> Option<(ReplyDetail, ReplySource)> {
    choice
        .project
        .map(|d| (d, ReplySource::Project))
        .or_else(|| {
            local.map(|l| {
                let source = match l.kind {
                    LocalKind::Habit => ReplySource::Habit,
                    LocalKind::Correction => ReplySource::Correction,
                };
                (l.detail, source)
            })
        })
        .or_else(|| shared.map(|d| (d, ReplySource::Shared)))
}

/// The choice a project's habit suggests carrying to every project, when
/// every project does not have it already. Only a habit (remarks in a row),
/// never one remark; only the choice, never what it rests on.
#[must_use]
pub fn share_suggestion(
    local: Option<&LocalReply>,
    shared: Option<ReplyDetail>,
) -> Option<ReplyDetail> {
    local
        .filter(|l| l.kind == LocalKind::Habit)
        .map(|l| l.detail)
        .filter(|d| shared != Some(*d))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod reply_tests;
