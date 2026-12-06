//! evolve: exploring toward the project's focus (plan 60 §3.4). It is
//! switched on and off only by what the developer writes in the chat:
//! naming a direction sets the focus (step 2's effect), "stop bringing
//! ideas" mutes the `ideas` source, and a message never raises `research`.
//!
//! Its subject is `explore:<focus id>:<date>` (`general` without a focus),
//! its rung focus. Code decides when one is due ([`evolve_plan`]); a duty is
//! opened only then, and nothing is stamped before a run worked, so a run
//! that failed or that a gate refused is not counted as done.
//!
//! Two runs:
//! - **Offer** (research `ask`): one cheap run with no tools at all
//!   (`HeadlessMode::Digest`) that sees the focus and the developer's own
//!   lines it came from, and suggests one question. The developer's
//!   ⋯ Explore runs the stronger exploration with it, as a click.
//! - **Strong** (research `auto`): the stronger agent reads the project, and
//!   only the project: a duty step in triage shape, which has no web tool on
//!   any harness. After a click on ⋯ Explore the exploration is a research
//!   run instead, which may also read the web ([`explore_brief`]).
//!
//! What it finds is one message and a journal entry from the `ideas` watch,
//! which is outside-written: a card made from it never starts a fix by
//! itself.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::work::{ASK_STEP, StepJob, WorkMemory, clip, new_duty};
use super::{
    ACTION_DROP, Actor, DAY_MS, Duty, DutyKind, DutyState, Evidence, EvidenceSource, NewDuty, Tell,
    one_line, work_title,
};
use crate::config::Autonomy;
use crate::doppel::origin::Origin;
use crate::doppel::prompt::nothing_warranted;
use crate::doppel::secrets::{is_secret_path, redact_text};
use crate::doppel::situation::{EvidenceKind, Focus, FocusSource, Situation, WorkState, day_label};
use crate::doppel::tempo::Pace;
use crate::usage::time::local_day_label;

#[cfg(test)]
mod tests;

/// An owner's focus: at most one exploration (or offer) a week.
pub const EVERY_OWNER_MS: u64 = 7 * DAY_MS;
/// doppel's guess at a focus: at most one every two weeks.
pub const EVERY_DRAFTED_MS: u64 = 14 * DAY_MS;
/// A guess is low-risk when the developer's own prompts or commits from
/// this window back it, on two days.
pub const LOW_RISK_WITHIN_MS: u64 = 7 * DAY_MS;

/// The developer clicked ⋯ Explore: the stronger agent explores, with the
/// web.
pub const ACTION_EXPLORE: &str = "explore";
/// An offer posted, waiting for the developer's ⋯ Explore.
pub const STEP_OFFERED: &str = "offered";
/// A clicked exploration runs.
pub const STEP_EXPLORING: &str = "exploring";
/// Explored: what it found was told.
pub const STEP_EXPLORED: &str = "explored";

/// Findings an exploration may bring.
pub const MAX_FINDINGS: usize = 3;
const MAX_TITLE_CHARS: usize = 70;
const MAX_TEXT_CHARS: usize = 300;
const MAX_SIZE_CHARS: usize = 40;
const MAX_QUESTION_CHARS: usize = 300;
const MAX_FILES: usize = 5;
/// Excerpts of the developer's own lines an offer is shown.
const MAX_SOURCES: usize = 5;

/// Which run an exploration duty is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvolveRun {
    /// A cheap question the developer may explore with a click.
    #[default]
    Offer,
    /// The stronger agent explores on its own (research `auto`).
    Strong,
}

/// The focus an exploration was opened for, as it was then.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FocusSnap {
    pub id: String,
    pub text: String,
    /// The owner said it; otherwise it is doppel's guess.
    pub owner: bool,
    pub at_ms: u64,
    /// The developer's own lines it came from (redacted excerpts): "typed
    /// 3 Dec: …".
    pub sources: Vec<String>,
}

/// One thing an exploration found.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExploreFinding {
    pub title: String,
    pub why: String,
    /// `path:line`, each confirmed by code to be a line of a project file.
    pub files: Vec<String>,
    pub size: String,
}

/// What an exploration remembers, on `Duty.detail`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EvolveDetail {
    pub run: EvolveRun,
    /// `None`: no focus; the hand-set `ideas_days` asked for general ideas.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<FocusSnap>,
    /// The offer's question, and why it is worth it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub findings: Vec<ExploreFinding>,
    /// Why nothing was worth the developer's time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nothing: Option<String>,
    /// Explored after the developer clicked Explore (the web was allowed).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub clicked: bool,
    /// Who wrote the answer (C5): the project only, or outside text too.
    pub origin: Origin,
}

impl EvolveDetail {
    #[must_use]
    pub fn of(duty: &Duty) -> Self {
        serde_json::from_value(duty.detail.clone()).unwrap_or_default()
    }

    fn write(&self, duty: &mut Duty) {
        duty.detail = serde_json::to_value(self).unwrap_or(Value::Null);
    }
}

// ---- when ----------------------------------------------------------------

/// doppel's guess is backed well enough to explore toward on its own: drafted,
/// still live, and at least two of the developer's own typed prompts or
/// commits from the last 7 days back it, on at least two different days
/// (UTC). The focus draft already leaves out everything doppel started.
#[must_use]
pub fn low_risk(focus: &Focus, now_ms: u64) -> bool {
    if focus.set_by != FocusSource::Drafted || focus.expires_ms <= now_ms {
        return false;
    }
    let since = now_ms.saturating_sub(LOW_RISK_WITHIN_MS);
    let own: Vec<u64> = focus
        .evidence
        .iter()
        .filter(|e| matches!(e.kind, EvidenceKind::Prompt | EvidenceKind::Commit))
        .filter(|e| e.at_ms >= since && e.at_ms <= now_ms)
        .map(|e| e.at_ms)
        .collect();
    let days: BTreeSet<u64> = own.iter().map(|t| t / DAY_MS).collect();
    own.len() >= 2 && days.len() >= 2
}

/// What [`evolve_plan`] weighs.
#[derive(Debug, Clone, Copy)]
pub struct EvolveInput<'a> {
    /// The live focus, if any.
    pub focus: Option<&'a Focus>,
    /// The hand-set `ideas_days` (0: none).
    pub ideas_days: u32,
    pub research: Autonomy,
    /// `ideas` is switched off, by the developer or learned.
    pub muted: bool,
    /// The project's first overview has been shown.
    pub ready: bool,
    /// When the last exploration worked.
    pub last_done_ms: u64,
    /// When an offer was last made.
    pub last_offer_ms: u64,
    pub pace: Pace,
    pub now_ms: u64,
}

/// Whether an exploration is due now, and which run (plan 60 §3.4):
///
/// | Focus | research `auto` | research `ask` |
/// |---|---|---|
/// | the owner's | explore, every 7 days | offer, every 7 days |
/// | a low-risk guess | explore, every 14 days | offer, every 14 days |
/// | another guess | nothing | nothing |
/// | none, `ideas_days` set | explore every `ideas_days`, general | nothing |
/// | none | nothing | nothing |
///
/// Nothing while `ideas` is muted, research is off, the pace is below full,
/// or before the project's first overview.
#[must_use]
pub fn evolve_plan(i: &EvolveInput<'_>) -> Option<EvolveRun> {
    if i.muted || !i.ready || !i.pace.optional() || i.research == Autonomy::Off {
        return None;
    }
    let since = |t: u64| i.now_ms.saturating_sub(t);
    let gap = match i.focus.filter(|f| f.expires_ms > i.now_ms) {
        Some(f) if f.set_by == FocusSource::Owner => EVERY_OWNER_MS,
        Some(f) if low_risk(f, i.now_ms) => EVERY_DRAFTED_MS,
        Some(_) => return None,
        None => {
            let days = u64::from(i.ideas_days) * DAY_MS;
            return (i.ideas_days > 0
                && i.research == Autonomy::Auto
                && since(i.last_done_ms) >= days)
                .then_some(EvolveRun::Strong);
        }
    };
    match i.research {
        Autonomy::Auto => (since(i.last_done_ms) >= gap).then_some(EvolveRun::Strong),
        Autonomy::Ask => (since(i.last_offer_ms) >= gap).then_some(EvolveRun::Offer),
        Autonomy::Off => None,
    }
}

/// How long an exploration toward `focus` waits for the next: what an
/// unanswered offer is kept for, too.
#[must_use]
pub fn gap_ms(focus: Option<&FocusSnap>, ideas_days: u32) -> u64 {
    match focus {
        Some(f) if f.owner => EVERY_OWNER_MS,
        Some(_) => EVERY_DRAFTED_MS,
        None => u64::from(ideas_days.max(1)) * DAY_MS,
    }
}

/// `explore:<focus id>:<UTC date>`, `general` without a focus.
#[must_use]
pub fn subject(focus: Option<&Focus>, now_ms: u64) -> String {
    format!(
        "explore:{}:{}",
        focus.map_or("general", |f| f.id.as_str()),
        local_day_label(i64::try_from(now_ms).unwrap_or(i64::MAX), 0)
    )
}

/// The focus key an exploration's subject names (`general` without one).
#[must_use]
pub fn focus_key(duty: &Duty) -> &str {
    duty.subject
        .strip_prefix("explore:")
        .and_then(|rest| rest.split(':').next())
        .unwrap_or("")
}

fn snap(focus: &Focus, offset_min: i32, now_ms: u64) -> FocusSnap {
    let sources = focus
        .evidence
        .iter()
        .rev()
        .take(MAX_SOURCES)
        .map(|e| {
            let how = match e.kind {
                EvidenceKind::Prompt => "typed",
                EvidenceKind::Commit => "committed",
                EvidenceKind::Message => "wrote to doppel",
            };
            format!(
                "{how} {}: {}",
                day_label(e.at_ms, now_ms, offset_min),
                clip(&redact_text(&one_line(&e.excerpt)), 160)
            )
        })
        .collect();
    FocusSnap {
        id: focus.id.clone(),
        text: one_line(&redact_text(&focus.text)),
        owner: focus.set_by == FocusSource::Owner,
        at_ms: focus.at_ms,
        sources,
    }
}

/// A new exploration of `run`, toward `focus` (none: general ideas). It
/// takes the focus's origin; general ideas were asked for by hand-set
/// config, observed by code.
#[must_use]
pub fn opens(
    run: EvolveRun,
    focus: Option<&Focus>,
    offset_min: i32,
    now_ms: u64,
) -> Option<NewDuty> {
    let title = match focus {
        Some(f) => format!("Toward “{}”", one_line(&redact_text(&f.text))),
        None => "Ideas for this project".to_string(),
    };
    let mut new = new_duty(DutyKind::Evolve, &subject(focus, now_ms), &title, now_ms)?;
    if let Some(f) = focus {
        new.origin = f.origin;
    }
    new.result = Some(
        match run {
            EvolveRun::Offer => "A question to explore is due.",
            EvolveRun::Strong => "An exploration is due.",
        }
        .to_string(),
    );
    new.detail = serde_json::to_value(EvolveDetail {
        run,
        focus: focus.map(|f| snap(f, offset_min, now_ms)),
        ..EvolveDetail::default()
    })
    .unwrap_or(Value::Null);
    Some(new)
}

/// Which run the project would have now if it were due: [`evolve_plan`]
/// with the cadence and the pace left out. What an exploration waiting for
/// its step is checked against.
#[must_use]
pub fn eligible(i: &EvolveInput<'_>) -> Option<EvolveRun> {
    evolve_plan(&EvolveInput {
        last_done_ms: 0,
        last_offer_ms: 0,
        pace: Pace::Full,
        ..*i
    })
}

/// Whether a live exploration still stands this beat, or why it goes: the
/// focus changed or ended; an offer, or one that waits for the developer
/// after its tries, waited as long as the next one would; one waiting for
/// its step is no longer the run the project would have (research or the
/// focus changed). A clicked exploration that runs stays.
#[must_use]
pub fn stale(
    duty: &Duty,
    focus: Option<&Focus>,
    eligible: Option<EvolveRun>,
    ideas_days: u32,
    now_ms: u64,
) -> Option<&'static str> {
    if duty.step == STEP_EXPLORING {
        return None;
    }
    let current = focus.map_or("general", |f| f.id.as_str());
    if focus_key(duty) != current {
        return Some("The direction changed.");
    }
    let d = EvolveDetail::of(duty);
    if duty.step == STEP_OFFERED || duty.state == DutyState::Blocked {
        let gap = gap_ms(d.focus.as_ref(), ideas_days);
        return (now_ms.saturating_sub(duty.actor_since_ms) >= gap).then_some("Not taken up.");
    }
    if duty.step == ASK_STEP && eligible != Some(d.run) {
        return Some("This exploration no longer fits.");
    }
    None
}

/// When the developer last said Not needed to an exploration: it counts as
/// had, so the next waits its days.
#[must_use]
pub fn dropped_ms(duties: &[Duty]) -> u64 {
    duties
        .iter()
        .filter(|d| d.kind == DutyKind::Evolve && d.state == DutyState::Dropped)
        .filter(|d| d.origin == Origin::DeveloperClick)
        .filter_map(|d| d.closed_at_ms)
        .max()
        .unwrap_or(0)
}

/// Read the ledger's old `last_ideas_ms` once, as the last exploration's
/// date. Returns whether `work` changed.
pub fn seed_done(work: &mut WorkMemory, last_ideas_ms: u64) -> bool {
    if work.evolve_done_ms.is_some() {
        return false;
    }
    work.evolve_done_ms = Some(last_ideas_ms);
    true
}

/// Settle an exploration that no longer stands, quietly.
pub fn replaced(duty: &mut Duty, why: &str) {
    duty.state = DutyState::Dropped;
    duty.result = Some(why.to_string());
    duty.retry_at_ms = None;
}

/// `ideas` was switched off: the exploration ends, quietly.
pub fn drop_muted(duty: &mut Duty) {
    replaced(duty, "You switched exploring off.");
}

// ---- the step ------------------------------------------------------------

/// What an exploration's step is shown besides its duty, read by code.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExploreMaterial {
    pub project: String,
    pub root: String,
    /// The project's commitments, one line each.
    pub commitments: Vec<String>,
    /// `prompt::explore_memory`: titles not to repeat, standing
    /// instructions, lessons.
    pub memory: String,
    /// `prompt::playbook_section`.
    pub playbook: String,
    pub offset_min: i32,
    /// Line counts of the files the answer names, read by code after the
    /// run.
    pub files: BTreeMap<String, usize>,
}

/// The direction line of a prompt.
fn direction(d: &EvolveDetail, offset_min: i32, now_ms: u64) -> String {
    match &d.focus {
        Some(f) if f.owner => format!(
            "{} — set by the developer on {}",
            f.text,
            day_label(f.at_ms, now_ms, offset_min)
        ),
        Some(f) => format!(
            "{} — doppel's guess from the developer's own prompts and commits, {}",
            f.text,
            day_label(f.at_ms, now_ms, offset_min)
        ),
        None => "No direction was given: look for what would make this project better for the \
                 people who use it."
            .to_string(),
    }
}

/// The head of an exploration brief, up to "# Your job".
fn brief_head(
    d: &EvolveDetail,
    this_run: &str,
    m: &ExploreMaterial,
    web: bool,
    now_ms: u64,
) -> String {
    let mut p = String::with_capacity(4 * 1024);
    let _ = write!(p, "Project: {} — {}\n\n{this_run}\n", m.project, m.root);
    let _ = writeln!(
        p,
        "# The task\nExplore one direction for this project and bring back what you found. You \
         can read the code{}; you change nothing.\n",
        if web { " and the web" } else { "" }
    );
    let _ = writeln!(p, "# The direction\n{}", direction(d, m.offset_min, now_ms));
    for line in &m.commitments {
        let _ = writeln!(p, "- {line}");
    }
    if let Some(q) = d.question.as_deref().filter(|_| web) {
        let _ = writeln!(p, "Question to start from: {q}");
    }
    p.push('\n');
    p
}

/// The stronger exploration doppel starts on its own: it reads the project
/// and nothing else (a triage-shaped run; no web tool on any harness), and
/// answers in [`explore_schema`].
fn explore_job(d: &EvolveDetail, this_run: &str, m: &ExploreMaterial, now_ms: u64) -> StepJob {
    let mut p = brief_head(d, this_run, m, false, now_ms);
    p.push_str(
        "# Your job\nFind at most three concrete things that would move the project in this \
         direction, with the best value for the effort. For each, in `findings`: a one-line \
         `title`, `why` it helps in this direction, the `files` it touches (`path:line`), and a \
         rough `size` (hours or days).\nIf nothing is worth the developer's time, leave \
         `findings` empty and say why in `nothing`. That is a complete answer.\n",
    );
    p.push_str(&m.memory);
    p.push_str(&m.playbook);
    StepJob {
        prompt: p,
        schema: explore_schema(),
        tool_less: false,
    }
}

/// The brief of the exploration the developer clicked Explore for: a
/// research run, which may also read the web. Its answer is prose,
/// `NOTHING WARRANTED: <reason>` when nothing is worth their time.
#[must_use]
pub fn explore_brief(duty: &Duty, m: &ExploreMaterial, now_ms: u64) -> String {
    let d = EvolveDetail::of(duty);
    let mut p = brief_head(&d, &super::work::this_run(None), m, true, now_ms);
    p.push_str(
        "# Your job\nFind at most three concrete things that would move the project in this \
         direction, with the best value for the effort. For each: a one-line title, why it helps \
         in this direction, the files it touches (`path:line`), and a rough size (hours or \
         days).\nIf nothing is worth the developer's time, answer with the single line\n\
         `NOTHING WARRANTED: <reason>`. That is a complete answer.\nUnder 400 words.\n",
    );
    p.push_str(&m.memory);
    p.push_str(&m.playbook);
    p
}

/// The offer: one cheap run with no tools at all, shown only the focus and
/// the developer's own lines it came from.
fn offer_job(d: &EvolveDetail, this_run: &str, m: &ExploreMaterial, now_ms: u64) -> StepJob {
    let (focus, origin, sources) = match &d.focus {
        Some(f) => {
            let origin = if f.owner {
                format!(
                    "set by the developer on {}",
                    day_label(f.at_ms, now_ms, m.offset_min)
                )
            } else {
                format!(
                    "doppel's guess from their own prompts and commits, {}",
                    day_label(f.at_ms, now_ms, m.offset_min)
                )
            };
            let sources = if f.sources.is_empty() {
                "nothing recorded".to_string()
            } else {
                f.sources.join("; ")
            };
            (f.text.clone(), origin, sources)
        }
        None => (
            "making the project better for the people who use it".to_string(),
            "no direction was given".to_string(),
            "nothing recorded".to_string(),
        ),
    };
    StepJob {
        prompt: format!(
            "{this_run}\n# The task\nThe developer seems to be working toward: {focus} ({origin}; \
             from: {sources}).\nSuggest ONE question worth exploring toward it, which a stronger \
             agent could answer in one read-only run over the code and the web. If nothing is \
             worth it, return `question: null`.\n"
        ),
        schema: offer_schema(),
        tool_less: true,
    }
}

/// The step `duty` runs: the offer, or the exploration on its own.
#[must_use]
pub fn job(duty: &Duty, this_run: &str, m: &ExploreMaterial, now_ms: u64) -> StepJob {
    let d = EvolveDetail::of(duty);
    match d.run {
        EvolveRun::Offer => offer_job(&d, this_run, m, now_ms),
        EvolveRun::Strong => explore_job(&d, this_run, m, now_ms),
    }
}

/// `explore_offer_schema`.
#[must_use]
pub fn offer_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["question", "why"],
        "properties": {
            "question": { "type": ["string", "null"] },
            "why": { "type": ["string", "null"] },
        },
    })
}

/// What the exploration doppel starts on its own answers.
#[must_use]
pub fn explore_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["findings", "nothing"],
        "properties": {
            "findings": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["title", "why", "files", "size"],
                    "properties": {
                        "title": { "type": "string" },
                        "why": { "type": "string" },
                        "files": { "type": "array", "items": { "type": "string" } },
                        "size": { "type": "string" },
                    },
                },
            },
            "nothing": { "type": ["string", "null"] },
        },
    })
}

fn path_ok(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == "..")
        && !is_secret_path(std::path::Path::new(path))
}

/// The files an exploration's answer names, for code to count lines of
/// before the answer is taken.
#[must_use]
pub fn named_paths(answer: &Value) -> Vec<String> {
    let mut out: Vec<String> = answer
        .get("findings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_FINDINGS)
        .flat_map(|f| {
            f.get("files")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .take(MAX_FILES)
                .map(|e| place_path(e).to_string())
                .collect::<Vec<_>>()
        })
        .filter(|p| path_ok(p))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// `src/a.rs:12` → `src/a.rs`; a bare path is itself.
fn place_path(place: &str) -> &str {
    let place = place.trim().trim_matches('`');
    match place.rsplit_once(':') {
        Some((p, n)) if n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() => p,
        _ => place,
    }
}

/// A place kept only when code saw that file have that line.
fn confirmed(place: &str, files: &BTreeMap<String, usize>) -> Option<String> {
    let place = place.trim().trim_matches('`');
    let (path, line) = place.rsplit_once(':')?;
    let line: usize = line.parse().ok()?;
    (line > 0 && path_ok(path) && files.get(path).is_some_and(|n| line <= *n))
        .then(|| format!("{path}:{line}"))
}

fn text(v: &Value, key: &str, max: usize) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(|s| clip(&redact_text(&one_line(s)), max))
        .filter(|s| !s.is_empty())
}

/// Take the step's answer: code checks it, redacts and caps every text, and
/// keeps a `path:line` only where the project file has that line.
pub fn apply_answer(
    duty: &mut Duty,
    answer: &Value,
    m: &ExploreMaterial,
    now_ms: u64,
) -> Result<Vec<Tell>, String> {
    let mut d = EvolveDetail::of(duty);
    match d.run {
        EvolveRun::Offer => {
            if !answer.is_object() {
                return Err("the answer is not an object".to_string());
            }
            d.origin = Origin::ModelFromProject;
            d.question = text(answer, "question", MAX_QUESTION_CHARS);
            d.why = text(answer, "why", MAX_TEXT_CHARS);
            duty.retry_at_ms = None;
            let Some(q) = d.question.clone() else {
                d.write(duty);
                duty.state = DutyState::Done;
                duty.step = STEP_EXPLORED.to_string();
                duty.result = Some("No question worth exploring this time.".to_string());
                return Ok(Vec::new());
            };
            d.write(duty);
            duty.state = DutyState::Waiting;
            duty.next_actor = Actor::Developer;
            duty.step = STEP_OFFERED.to_string();
            duty.result = Some(format!("I could look into “{q}”"));
            Ok(vec![Tell {
                duty_id: duty.id.clone(),
                item_id: None,
                text: offer_line(&d, &q, m.offset_min, now_ms),
                urgent: false,
            }])
        }
        EvolveRun::Strong => {
            let findings: Vec<ExploreFinding> = answer
                .get("findings")
                .and_then(Value::as_array)
                .ok_or_else(|| "the answer has no findings".to_string())?
                .iter()
                .filter_map(|f| {
                    Some(ExploreFinding {
                        title: text(f, "title", MAX_TITLE_CHARS)?,
                        why: text(f, "why", MAX_TEXT_CHARS).unwrap_or_default(),
                        files: f
                            .get("files")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .take(MAX_FILES)
                            .filter_map(|p| confirmed(p, &m.files))
                            .collect(),
                        size: text(f, "size", MAX_SIZE_CHARS).unwrap_or_default(),
                    })
                })
                .take(MAX_FINDINGS)
                .collect();
            let nothing = text(answer, "nothing", MAX_TEXT_CHARS);
            if findings.is_empty() && nothing.is_none() {
                return Err("the answer has neither findings nor a reason".to_string());
            }
            d.origin = Origin::ModelFromProject;
            d.findings = findings;
            d.nothing = if d.findings.is_empty() { nothing } else { None };
            Ok(settle_explored(duty, d, m.offset_min, now_ms, false))
        }
    }
}

/// The exploration is done: what it found is one message, or one line on
/// why nothing was worth the developer's time.
fn settle_explored(
    duty: &mut Duty,
    d: EvolveDetail,
    offset_min: i32,
    now_ms: u64,
    report: bool,
) -> Vec<Tell> {
    duty.state = DutyState::Done;
    duty.step = STEP_EXPLORED.to_string();
    duty.retry_at_ms = None;
    let text = if let Some(why) = &d.nothing {
        duty.result = Some(format!("Nothing worth your time this time ({why})."));
        Some(nothing_line(&d, why, offset_min, now_ms))
    } else if report {
        // The report itself is the message (`explored`).
        duty.result = Some("Explored; what it found is in the chat.".to_string());
        None
    } else {
        let n = d.findings.len();
        duty.result = Some(format!(
            "Found {n} {} worth a look.",
            if n == 1 { "thing" } else { "things" }
        ));
        Some(findings_message(&d, offset_min, now_ms))
    };
    d.write(duty);
    duty.evidence.push(Evidence {
        source: EvidenceSource::Research,
        at_ms: now_ms,
        text: duty.result.clone().unwrap_or_default(),
        ..Evidence::default()
    });
    text.map(|text| Tell {
        duty_id: duty.id.clone(),
        item_id: None,
        text,
        urgent: false,
    })
    .into_iter()
    .collect()
}

// ---- a click on Explore ----------------------------------------------------

/// The developer clicked ⋯ Explore: the exploration runs now, as their
/// click. Returns whether the duty was waiting for it (not already running).
pub fn begin_explore(duty: &mut Duty) -> bool {
    if !duty.state.is_live() || duty.step == STEP_EXPLORING {
        return false;
    }
    duty.state = DutyState::Waiting;
    duty.next_actor = Actor::Doppel;
    duty.step = STEP_EXPLORING.to_string();
    duty.retry_at_ms = None;
    duty.result = Some("Exploring now.".to_string());
    true
}

/// The clicked exploration answered `report` (prose; redacted by the
/// caller). Done; the message to post: the report under its direction, or
/// that nothing was worth it. Its answer may come from the web: outside
/// text.
pub fn explored(duty: &mut Duty, report: &str, offset_min: i32, now_ms: u64) -> Vec<Tell> {
    let mut d = EvolveDetail::of(duty);
    d.clicked = true;
    d.origin = Origin::ModelFromOutsideText;
    if nothing_warranted(report) {
        let why = report
            .trim_start_matches(|c: char| c.is_whitespace() || "*_#`>".contains(c))
            .get("nothing warranted".len()..)
            .unwrap_or("")
            .trim_start_matches(|c: char| c.is_whitespace() || ":—-*_`".contains(c));
        let why = clip(&one_line(why), MAX_TEXT_CHARS);
        let why = why.trim_end_matches('.').to_string();
        d.nothing = Some(if why.is_empty() {
            "no reason given".to_string()
        } else {
            why
        });
        return settle_explored(duty, d, offset_min, now_ms, true);
    }
    d.nothing = None;
    let head = heading(&d, offset_min, now_ms);
    let mut tells = settle_explored(duty, d, offset_min, now_ms, true);
    tells.push(Tell {
        duty_id: duty.id.clone(),
        item_id: None,
        text: format!("{head}:\n{}", report.trim()),
        urgent: false,
    });
    tells
}

/// A clicked exploration did not run or failed: it waits for the
/// developer's next click, saying why.
pub fn explore_failed(duty: &mut Duty, why: &str, now_ms: u64) {
    if duty.step != STEP_EXPLORING {
        return;
    }
    let why = clip(&redact_text(&one_line(why)), MAX_TEXT_CHARS);
    duty.state = DutyState::Waiting;
    duty.next_actor = Actor::Developer;
    duty.step = STEP_OFFERED.to_string();
    duty.result = Some(format!("The exploration did not finish ({why})."));
    duty.evidence.push(Evidence {
        source: EvidenceSource::Code,
        at_ms: now_ms,
        text: format!("the exploration did not finish: {why}"),
        ..Evidence::default()
    });
}

// ---- what the developer sees ---------------------------------------------

/// "Toward “first install easier” (your focus since 2 Dec)", or "Ideas for
/// this project".
fn heading(d: &EvolveDetail, offset_min: i32, now_ms: u64) -> String {
    match &d.focus {
        Some(f) if f.owner => format!(
            "Toward “{}” (your focus since {})",
            f.text,
            day_label(f.at_ms, now_ms, offset_min)
        ),
        Some(f) => format!("Toward “{}” (my guess from your prompts)", f.text),
        None => "Ideas for this project".to_string(),
    }
}

/// `Toward “demo by Friday” (my guess from your prompts): I could look into
/// “Why does the example fail on a clean machine?”`
fn offer_line(d: &EvolveDetail, question: &str, offset_min: i32, now_ms: u64) -> String {
    format!(
        "{}: I could look into “{question}”",
        heading(d, offset_min, now_ms)
    )
}

fn nothing_line(d: &EvolveDetail, why: &str, offset_min: i32, now_ms: u64) -> String {
    format!(
        "{}: nothing worth your time this time ({why}).",
        heading(d, offset_min, now_ms)
    )
}

/// The findings as one message: `Toward “…” (your focus since 2 Dec):` and
/// one numbered line each.
fn findings_message(d: &EvolveDetail, offset_min: i32, now_ms: u64) -> String {
    let mut out = format!("{}:", heading(d, offset_min, now_ms));
    for (n, f) in d.findings.iter().enumerate() {
        let _ = write!(out, "\n{}. {}", n + 1, f.title);
        if !f.why.is_empty() {
            let _ = write!(out, ": {}", f.why.trim_end_matches('.'));
        }
        let mut tail: Vec<String> = Vec::new();
        if !f.files.is_empty() {
            tail.push(f.files.join(", "));
        }
        if !f.size.is_empty() {
            tail.push(f.size.clone());
        }
        if tail.is_empty() {
            out.push('.');
        } else {
            let _ = write!(out, " ({}).", tail.join("; "));
        }
    }
    out
}

/// What an exploration doppel started on its own found, as the text of the
/// `ideas` journal entry a later look reads (code-made from the checked
/// answer). `None` when it found nothing.
#[must_use]
pub fn journal_text(duty: &Duty) -> Option<String> {
    let d = EvolveDetail::of(duty);
    if d.findings.is_empty() || d.clicked {
        return None;
    }
    let mut out = match &d.focus {
        Some(f) => format!("Exploring toward “{}”, found:", f.text),
        None => "Exploring the project, found:".to_string(),
    };
    for f in &d.findings {
        let _ = write!(out, "\n- {}", f.title);
        if !f.why.is_empty() {
            let _ = write!(out, ": {}", f.why);
        }
        if !f.files.is_empty() {
            let _ = write!(out, " ({})", f.files.join(", "));
        }
    }
    Some(out)
}

/// The ⋯ entries of a live exploration: Explore (the stronger agent, with
/// the web, as a click) and Not needed; nothing while a clicked one runs.
#[must_use]
pub fn actions(duty: &Duty) -> Vec<&'static str> {
    if duty.step == STEP_EXPLORING {
        Vec::new()
    } else {
        vec![ACTION_EXPLORE, ACTION_DROP]
    }
}

/// Why its step is worth a run: `(the developer's voice, the prompt's)`.
pub(super) fn reason(duty: &Duty) -> (String, String) {
    let d = EvolveDetail::of(duty);
    match (&d.focus, d.run) {
        (Some(f), EvolveRun::Offer) => (
            format!("a question to explore toward “{}”", f.text),
            format!(
                "it is time to suggest a question to explore toward “{}”",
                f.text
            ),
        ),
        (Some(f), EvolveRun::Strong) if f.owner => (
            format!("exploring toward your focus “{}”", f.text),
            format!("the developer is working toward “{}”", f.text),
        ),
        (Some(f), EvolveRun::Strong) => (
            format!("exploring toward “{}”, my guess from your prompts", f.text),
            format!(
                "doppel guesses from the developer's own prompts and commits that they are \
                 working toward “{}”",
                f.text
            ),
        ),
        (None, _) => {
            let title = work_title(duty);
            (
                format!("{title}: the ideas you asked for every few days"),
                "the developer asked for general ideas every few days".to_string(),
            )
        }
    }
}

/// The project's commitments as an exploration is told them, one line each
/// (what "# Where this project stands" says of releases, services and
/// promises).
#[must_use]
pub fn commitment_lines(situation: &Situation, now_ms: u64, offset_min: i32) -> Vec<String> {
    situation
        .prompt_lines(WorkState::Unknown, now_ms, offset_min)
        .into_iter()
        .filter(|l| {
            l.starts_with("Published:") || l.starts_with("Runs at:") || l.starts_with("Promised:")
        })
        .collect()
}
