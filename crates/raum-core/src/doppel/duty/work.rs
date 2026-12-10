//! The duties beyond the first four (plan 60): an issue waiting for an
//! answer ([`respond`](super::respond)), a dependency update that is not a
//! plain merge ([`maintain`](super::maintain)), a tidy pass
//! ([`tidy`](super::tidy)), exploring toward the project's focus
//! ([`evolve`](super::evolve)) and an error a log keeps showing
//! ([`operate`](super::operate)).
//!
//! Each kind has two halves. Its **sync** is code only and runs every beat
//! at any pace, even with the budget spent: it opens, moves and closes rows
//! from what the watches and the project's own tools saw. Its **model
//! step** is one run inside one duty, started only when the one picker
//! (`select::rank_work`) chose that duty and [`step_gate`] lets it, at most
//! one at a time across the app. A duty wants its step while it is open,
//! doppel acts next and its step is [`ASK_STEP`] ([`wants_step`]).
//!
//! This module holds what the five share. A kind is a description
//! ([`KindSpec`] in [`KINDS`]: what it follows, what mutes it, what its
//! step is told and may decide, why its step is worth a run, its ⋯
//! entries) plus its own opener and closer in its module. Around them one
//! frame: the gate, the candidates the picker ranks, one step prompt
//! ([`job`]: [`this_run`], the task, what code read, the choices), one
//! answer shape ([`Decision`]) taken by one apply ([`apply_answer`]), one
//! card a click works on ([`card_from`]), and which journal fact a duty
//! already follows ([`covers`]). A tidy pass and an exploration keep their
//! own answers (lists of cleanups or findings, an exploration's question):
//! they are not one decision.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::engine::watch_of;
use super::{
    Actor, Budget, Duty, DutyKind, DutyState, Evidence, EvidenceSource, HOUR_MS, MAX_ATTEMPTS,
    NewDuty, Tell, backoff_ms, evolve, maintain, one_line, operate, path_ok, respond, tidy,
    work_title,
};
use crate::doppel::effects::VerdictKind;
use crate::doppel::headless::HeadlessMode;
use crate::doppel::model::{Ledger, WorkKind};
use crate::doppel::origin::Origin;
use crate::doppel::prompts::{as_doppel, block};
use crate::doppel::secrets::redact_text;
use crate::doppel::select::{self, Candidate};
use crate::doppel::situation::{Rung, Selection, Situation};
use crate::doppel::{
    WATCH_AUDIT, WATCH_DEPENDABOT_PRS, WATCH_IDEAS, WATCH_ISSUES, WATCH_LOGS,
    WATCH_SECURITY_ALERTS, WATCH_TIDY,
};

#[cfg(test)]
mod tests;

/// The step a kind's sync sets when the duty wants its model step; the
/// step's answer moves it on.
pub const ASK_STEP: &str = "ask";

/// The result a step waiting for the budget leaves on its duty, so its line
/// reads "waiting for the budget" ([`step_gate`]'s reason; the frontend's
/// `DOPPEL_BUDGET_WAIT`). Any other wait, or the step running, clears it.
pub const BUDGET_WAIT: &str = "Waiting for the budget";

/// Paid runs one duty may use on its own, of any kind: the safety default
/// under the budget. A click is not counted against it.
pub const RUNS_PER_DUTY: u32 = 3;

/// Longest summary a step's answer leaves on its duty.
pub(super) const MAX_SUMMARY_CHARS: usize = 300;
/// Longest reason and draft reply an answer keeps.
const MAX_REASON_CHARS: usize = 300;
const MAX_DRAFT_CHARS: usize = 1_200;
/// Places an answer keeps, each one code confirmed.
pub const MAX_PLACES: usize = 5;
/// The step a decided duty sits at, waiting for whoever acts next.
pub const PROPOSED_STEP: &str = "proposed";
/// ⋯ entries every kind that leads to a card shares: a stronger agent
/// looks into it, or a fix starts in a worktree. Both are clicks.
pub const ACTION_INVESTIGATE: &str = "investigate";
pub const ACTION_FIX: &str = "fix";

/// The system prompt of every duty step: who doppel is, then that this run
/// does one piece of work and changes nothing (`prompts/duty.md`).
pub const DUTY_SYSTEM_PROMPT: &str = as_doppel!(block!(DUTY, "system"));

/// Which model a step runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// The cheap model looks run on.
    Cheap,
    /// The stronger agent investigations run on.
    Strong,
}

/// One choice a step may make, in the one answer shape ([`Decision`]).
#[derive(Debug, Clone, Copy)]
pub struct Choice {
    /// The `decision` it is answered as.
    pub id: &'static str,
    /// What the step is told it means.
    pub means: &'static str,
    /// The sentence the duty's line proposes it with ("I suggest merging
    /// it"); empty when the answer only explains and the line stays.
    pub suggest: &'static str,
    /// Who acts next once it is chosen.
    pub next: Actor,
    /// Which of the answer's other fields it keeps.
    pub reason: bool,
    pub draft: bool,
    pub places: bool,
}

impl Choice {
    /// A choice that keeps only the decision and its summary.
    #[must_use]
    pub const fn new(
        id: &'static str,
        next: Actor,
        means: &'static str,
        suggest: &'static str,
    ) -> Self {
        Self {
            id,
            means,
            suggest,
            next,
            reason: false,
            draft: false,
            places: false,
        }
    }

    /// It keeps `reason` too.
    #[must_use]
    pub const fn with_reason(mut self) -> Self {
        self.reason = true;
        self
    }

    /// It keeps a `draft` reply too.
    #[must_use]
    pub const fn with_draft(mut self) -> Self {
        self.draft = true;
        self
    }

    /// It keeps the `places` code confirms too.
    #[must_use]
    pub const fn with_places(mut self) -> Self {
        self.places = true;
        self
    }
}

/// What one kind is: what it follows, what its step is told and may
/// decide, and when the budget lets it run.
#[derive(Debug, Clone, Copy)]
pub struct KindSpec {
    pub kind: DutyKind,
    /// What its duties follow, inside a sentence: "issues waiting for an
    /// answer".
    pub label: &'static str,
    /// The source whose mute stops it (`issues`).
    pub source: &'static str,
    /// Where the picker ranks its step: never `Due` (`rank_work` lifts
    /// anything due within a day).
    pub rung: Rung,
    pub tier: Tier,
    /// Work that can wait for a better day: its step runs only with more
    /// than half of the budget left (`Pace::optional`), as the pace promises
    /// for exploring and a tidy pass. Any other step runs while the pace
    /// allows routine work (`Pace::routine`).
    pub optional: bool,
    /// Its step reads text written outside the project (an issue, log
    /// lines): it runs with no tools at all, and what it decides only
    /// proposes.
    pub outside_text: bool,
    /// The line a live duty is left with when its source is switched off.
    pub muted: &'static str,
    /// What its step is told the task is.
    pub task: &'static str,
    /// What its step decides between; empty for a kind whose answer is its
    /// own list (a tidy pass's cleanups, an exploration's findings).
    pub choices: &'static [Choice],
    /// What the step is told `summary` (and `places`) are.
    pub summary: &'static str,
    /// Why its step is worth a run: `(the developer's voice, the prompt's)`,
    /// made by code.
    pub reason: fn(&Duty, u64) -> (String, String),
    /// The ⋯ entries of a live duty of the kind, in the order they show.
    pub actions: fn(&Duty) -> Vec<&'static str>,
    /// The card its Fix, Investigate or Clean up works on, or why there is
    /// none.
    pub card: fn(&Duty, &CardInput) -> Result<Card, &'static str>,
    /// Its card's fix prompt names the repository's default branch, which
    /// a click asks GitHub for first.
    pub card_names_branch: bool,
}

/// The five kinds (plan 60 §3.0).
pub const KINDS: &[KindSpec] = &[
    KindSpec {
        kind: DutyKind::Respond,
        label: "issues waiting for an answer",
        source: WATCH_ISSUES,
        rung: Rung::Demand,
        tier: Tier::Cheap,
        optional: false,
        outside_text: true,
        muted: "You switched off following issues.",
        task: respond::TASK,
        choices: respond::CHOICES,
        summary: respond::SUMMARY,
        reason: respond::reason,
        actions: respond::actions,
        card: respond::card,
        card_names_branch: false,
    },
    KindSpec {
        kind: DutyKind::Maintain,
        label: "dependency updates that need a decision",
        source: WATCH_DEPENDABOT_PRS,
        rung: Rung::Demand,
        tier: Tier::Cheap,
        optional: false,
        outside_text: false,
        muted: "You switched off following dependency updates.",
        task: maintain::TASK,
        choices: maintain::CHOICES,
        summary: maintain::SUMMARY,
        reason: maintain::reason,
        actions: maintain::actions,
        card: maintain::card,
        card_names_branch: true,
    },
    KindSpec {
        kind: DutyKind::Tidy,
        label: "tidying up",
        source: WATCH_TIDY,
        rung: Rung::Upkeep,
        tier: Tier::Cheap,
        optional: true,
        outside_text: false,
        muted: "You switched tidying off.",
        task: "",
        choices: &[],
        summary: "",
        reason: tidy::reason,
        actions: tidy::actions,
        card: tidy::card,
        card_names_branch: false,
    },
    KindSpec {
        kind: DutyKind::Evolve,
        label: "exploring toward your focus",
        source: WATCH_IDEAS,
        rung: Rung::Focus,
        tier: Tier::Strong,
        optional: true,
        outside_text: false,
        muted: "You switched exploring off.",
        task: "",
        choices: &[],
        summary: "",
        reason: evolve::reason,
        actions: evolve::actions,
        card: no_card,
        card_names_branch: false,
    },
    KindSpec {
        kind: DutyKind::Operate,
        label: "errors in the logs",
        source: WATCH_LOGS,
        rung: Rung::Demand,
        tier: Tier::Cheap,
        optional: false,
        outside_text: true,
        muted: operate::MUTED,
        task: operate::TASK,
        choices: operate::CHOICES,
        summary: operate::SUMMARY,
        reason: operate::reason,
        actions: operate::actions,
        card: operate::card,
        card_names_branch: false,
    },
];

/// The spec of one of the five kinds; `None` for the others.
#[must_use]
pub fn spec(kind: DutyKind) -> Option<&'static KindSpec> {
    KINDS.iter().find(|s| s.kind == kind)
}

/// What a click gives a kind to make its card from, beyond the duty.
#[derive(Debug, Clone, Copy)]
pub struct CardInput<'a> {
    /// The project's ledger: what its log targets are called.
    pub ledger: &'a Ledger,
    /// The branch a fix opens its pull request against.
    pub default_branch: &'a str,
    /// Which of a tidy pass's cleanups.
    pub cleanup: usize,
}

/// The card a click on Fix, Investigate or Clean up works on, as a ledger
/// item takes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Card {
    pub title: String,
    pub why: String,
    /// Where to look: the places code confirmed, else what the duty
    /// follows.
    pub evidence: Vec<String>,
    pub prompt: String,
    /// The watch it belongs to.
    pub watch: &'static str,
    /// The first is its key: a second click finds the card the first made.
    pub sources: Vec<String>,
    /// Its step read text written outside the project: doppel never
    /// starts a fix of it on its own.
    pub outside_input: bool,
    /// The duty has at most one card and remembers it (`item_id`); a tidy
    /// pass has one per cleanup.
    pub per_duty: bool,
}

/// The card a click works on, made from the duty by its kind. A card of a
/// kind whose step reads outside text is outside input, whatever the kind
/// put in it.
///
/// # Errors
/// Why there is none: the cleanup is no longer offered, or the kind has no
/// card.
pub fn card_from(duty: &Duty, input: &CardInput) -> Result<Card, &'static str> {
    let spec = spec(duty.kind).ok_or(NO_CARD)?;
    let mut card = (spec.card)(duty, input)?;
    if card.evidence.is_empty() {
        card.evidence.push(duty.subject.clone());
    }
    if card.sources.is_empty() {
        card.sources.push(duty.subject.clone());
    }
    card.outside_input = spec.outside_text;
    Ok(card)
}

const NO_CARD: &str = "There is nothing to work on here.";

fn no_card(_: &Duty, _: &CardInput) -> Result<Card, &'static str> {
    Err(NO_CARD)
}

/// The kind of work selection weighs a kind's step as.
#[must_use]
pub fn work_kind(kind: DutyKind) -> Option<WorkKind> {
    Some(match kind {
        DutyKind::Respond => WorkKind::Respond,
        DutyKind::Maintain => WorkKind::Maintain,
        DutyKind::Tidy => WorkKind::Tidy,
        DutyKind::Evolve => WorkKind::Evolve,
        DutyKind::Operate => WorkKind::Operate,
        DutyKind::Verify
        | DutyKind::Condition
        | DutyKind::Fix
        | DutyKind::Decision
        | DutyKind::Publish
        | DutyKind::Other => return None,
    })
}

/// The tier `duty`'s step runs on: its kind's, except an exploration's
/// offer, which is one cheap run. `None` for a kind that is not one of the
/// five.
#[must_use]
pub fn step_tier(duty: &Duty) -> Option<Tier> {
    let spec = spec(duty.kind)?;
    Some(
        if duty.kind == DutyKind::Evolve
            && evolve::EvolveDetail::of(duty).run == evolve::EvolveRun::Offer
        {
            Tier::Cheap
        } else {
            spec.tier
        },
    )
}

/// Whether the budget leaves room for a step of `spec`: never while it is
/// spent; an optional step only with more than half left, any other while
/// the pace allows routine work.
#[must_use]
pub fn budget_allows(spec: &KindSpec, budget: Budget) -> bool {
    !budget.spent
        && if spec.optional {
            budget.pace.optional()
        } else {
            budget.pace.routine()
        }
}

// ---- the gate ------------------------------------------------------------

/// Everything besides the duty the gate weighs, gathered by the caller.
#[derive(Debug, Clone, Copy)]
pub struct GateInput<'a> {
    pub duty: &'a Duty,
    pub spec: &'a KindSpec,
    pub budget: Budget,
    /// The project, or doppel there, is paused.
    pub paused: bool,
    /// The developer switched the kind's source off.
    pub muted: bool,
    /// An agent session of the project is working.
    pub session_working: bool,
    /// Runs counted against the project's looks in the last 24 hours, and
    /// its daily cap (`tempo::project_share`).
    pub look_runs_today: u32,
    pub look_cap: u32,
    /// Stronger-agent runs in the project in the last 24 hours (and those
    /// still running), and how many it may have (`daily_strong_cap`).
    pub strong_runs_today: u32,
    pub strong_cap: u32,
    /// The developer lets doppel investigate on its own (`research =
    /// auto`): only then does a stronger step start by itself.
    pub research_auto: bool,
    /// A paid duty step runs somewhere in the app, or a look in this
    /// project.
    pub step_in_flight: bool,
    pub now_ms: u64,
}

/// Why a step does not start now. Written onto the duty only when it says
/// when to try again or blocks it; a pause, a mute or another step in
/// flight writes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deferral {
    /// In the developer's words.
    pub why: String,
    pub retry_at_ms: Option<u64>,
    /// Never on its own again: the duty waits for the developer.
    pub block: bool,
}

impl Deferral {
    fn skip(why: &str) -> Self {
        Self {
            why: why.to_string(),
            retry_at_ms: None,
            block: false,
        }
    }

    fn block(why: &str) -> Self {
        Self {
            why: why.to_string(),
            retry_at_ms: None,
            block: true,
        }
    }

    fn in_an_hour(why: &str, now_ms: u64) -> Self {
        Self {
            why: why.to_string(),
            retry_at_ms: Some(now_ms + HOUR_MS),
            block: false,
        }
    }
}

/// Whether a duty's paid step may start on its own now. In order: paused,
/// muted, another step in flight, a stronger step while research is not
/// `auto` (nothing written); three failed tries or [`RUNS_PER_DUTY`] runs
/// (blocked on the developer); the budget and the pace ([`budget_allows`],
/// [`BUDGET_WAIT`]), the project's daily cap of looks or of stronger runs,
/// a session working there (each tried again in an hour).
pub fn step_gate(g: &GateInput<'_>) -> Result<(), Deferral> {
    let now = g.now_ms;
    if g.paused {
        return Err(Deferral::skip("Paused"));
    }
    if g.muted {
        return Err(Deferral::skip("You switched this off"));
    }
    if g.step_in_flight {
        return Err(Deferral::skip("Another step is running"));
    }
    let tier = step_tier(g.duty).unwrap_or(g.spec.tier);
    if tier == Tier::Strong && !g.research_auto {
        return Err(Deferral::skip("Investigations wait for you"));
    }
    if g.duty.attempts >= MAX_ATTEMPTS {
        return Err(Deferral::block("Tried three times; waiting for you."));
    }
    if g.duty.runs >= g.duty.run_cap {
        return Err(Deferral::block("Had its share; waiting for you."));
    }
    if !budget_allows(g.spec, g.budget) {
        return Err(Deferral::in_an_hour(BUDGET_WAIT, now));
    }
    let within_cap = match tier {
        Tier::Cheap => g.look_runs_today < g.look_cap,
        Tier::Strong => g.strong_runs_today < g.strong_cap,
    };
    if !within_cap {
        return Err(Deferral::in_an_hour("Had its share today", now));
    }
    if g.session_working {
        return Err(Deferral::in_an_hour("You are working in this project", now));
    }
    Ok(())
}

/// Write `deferral` onto `duty`: blocked on the developer with its line,
/// or its next try; the why as evidence, never the same twice in a row.
/// Returns whether anything changed (a skip changes nothing).
pub fn apply_deferral(duty: &mut Duty, deferral: &Deferral, now_ms: u64) -> bool {
    if deferral.block {
        duty.state = DutyState::Blocked;
        duty.next_actor = Actor::Developer;
        duty.result = Some(deferral.why.clone());
        duty.retry_at_ms = None;
    } else if let Some(at) = deferral.retry_at_ms {
        duty.retry_at_ms = Some(at);
        if deferral.why == BUDGET_WAIT {
            duty.result = Some(BUDGET_WAIT.to_string());
        } else if duty.result.as_deref() == Some(BUDGET_WAIT) {
            duty.result = None;
        }
    } else {
        return false;
    }
    if duty.evidence.last().map(|e| e.text.as_str()) != Some(deferral.why.as_str()) {
        duty.evidence.push(Evidence {
            source: EvidenceSource::Code,
            at_ms: now_ms,
            text: deferral.why.clone(),
            ..Evidence::default()
        });
    }
    true
}

// ---- what the picker ranks ------------------------------------------------

/// A new duty of one of the five kinds, as its sync opens it: open, doppel
/// acting next at [`ASK_STEP`], observed by code, with [`RUNS_PER_DUTY`]
/// paid runs (a duty without runs may not spend at all). `None` for
/// plan 40's kinds. The sync fills in the rest (anchor, detail, when the
/// wait began).
#[must_use]
pub fn new_duty(kind: DutyKind, subject: &str, title: &str, now_ms: u64) -> Option<NewDuty> {
    spec(kind)?;
    Some(NewDuty {
        kind,
        subject: subject.to_string(),
        title: title.to_string(),
        state: DutyState::Open,
        next_actor: Actor::Doppel,
        step: ASK_STEP.to_string(),
        origin: Origin::ObservedByCode,
        run_cap: RUNS_PER_DUTY,
        observed_at_ms: now_ms,
        ..NewDuty::default()
    })
}

/// Whether `duty` wants its model step now: one of the five kinds, open,
/// doppel acting next, at [`ASK_STEP`], and its next try has come.
#[must_use]
pub fn wants_step(duty: &Duty, now_ms: u64) -> bool {
    spec(duty.kind).is_some()
        && duty.state == DutyState::Open
        && duty.next_actor == Actor::Doppel
        && duty.step == ASK_STEP
        && duty.retry_at_ms.is_none_or(|t| t <= now_ms)
}

/// The selector's input (C4): one candidate per duty that wants its step
/// ([`wants_step`]), built with [`Duty::candidate`], so its id, date and
/// age are the duty's own. Its rung is the kind's home rung, or
/// `Commitment` when the developer promised something about its subject;
/// never `Due` (`rank_work` lifts what is due within a day). The reason is
/// made by code from the kind's template, in the developer's voice and in
/// the prompt's.
#[must_use]
pub fn candidates(duties: &[Duty], situation: &Situation, now_ms: u64) -> Vec<Candidate> {
    duties
        .iter()
        .filter(|d| wants_step(d, now_ms))
        .filter_map(|d| {
            let spec = spec(d.kind)?;
            let kind = work_kind(d.kind)?;
            let rung = if situation.due_for(&d.subject, now_ms).is_some() {
                Rung::Commitment
            } else {
                spec.rung
            };
            let (reason, because) = (spec.reason)(d, now_ms);
            Some(d.candidate(rung, kind, reason, because))
        })
        .collect()
}

/// How every step's prompt opens: what the picker chose it for and why, in
/// the words an elective look gets them (`select::what`, the selection's
/// `because`, `select::basis`); for a step the developer clicked, that
/// they asked for it.
#[must_use]
pub fn this_run(selection: Option<&Selection>) -> String {
    match selection {
        Some(s) => format!(
            "# This run\nThis run: {}, because {}.\n{}\nIf nothing is worth doing for it, that is \
             a complete answer.\n",
            select::what(s),
            s.because,
            select::basis(s),
        ),
        None => "# This run\nThe developer asked for this.\n".to_string(),
    }
}

// ---- the step ------------------------------------------------------------

/// What one model step runs, built by its kind.
#[derive(Debug, Clone, PartialEq)]
pub struct StepJob {
    pub prompt: String,
    /// The answer's JSON schema (strict-mode style, like `ops_schema`).
    pub schema: Value,
    /// No tools at all and an empty working directory
    /// (`HeadlessMode::Digest`); otherwise read-only in the project. A
    /// step that reads text from outside the project is always tool-less.
    pub tool_less: bool,
}

impl StepJob {
    /// How the harness runs it: [`HeadlessMode::Digest`] when tool-less,
    /// else [`HeadlessMode::Triage`], read-only in the project like a look.
    #[must_use]
    pub fn mode(&self) -> HeadlessMode<'_> {
        if self.tool_less {
            HeadlessMode::Digest {
                schema: &self.schema,
            }
        } else {
            HeadlessMode::Triage {
                schema: &self.schema,
            }
        }
    }
}

/// What a step is shown besides its duty, gathered by code before it runs
/// (`commands/doppel/duties/work.rs`): the kind says what it needs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Material {
    /// Nothing beyond the duty.
    #[default]
    None,
    /// respond: the issue and the code raum found for it.
    Issue(Box<respond::IssueMaterial>),
    /// maintain: the failing checks counted, the package's use, and after
    /// the run the line counts of the files the answer names.
    Update(Box<maintain::UpdateMaterial>),
    /// maintain's batch: nothing beyond the duty, whose detail holds the
    /// project's routine updates; its step only writes their message.
    Batch,
    /// tidy: after the run, the line counts of the files the answer names.
    Tidy(Box<tidy::TidyMaterial>),
    /// operate: one group of error lines, counted, with its redacted
    /// samples (only this tool-less step sees them).
    Logs(Box<operate::LogMaterial>),
    /// evolve: the project's commitments and memory, and after the run the
    /// line counts of the files the answer names.
    Explore(Box<evolve::ExploreMaterial>),
}

impl Material {
    /// The files an answer names that code must count lines of before the
    /// answer is taken (an update's `places`, an exploration's files, a
    /// cleanup's files); empty for other kinds.
    #[must_use]
    pub fn paths_to_confirm(&self, answer: &Value) -> Vec<String> {
        match self {
            Self::Update(_) => place_paths(answer),
            Self::Explore(_) => evolve::named_paths(answer),
            Self::Tidy(_) => tidy::named_paths(answer),
            Self::None | Self::Batch | Self::Issue(_) | Self::Logs(_) => Vec::new(),
        }
    }

    /// Record a file's line count (`None`: not a file of the project).
    pub fn confirm(&mut self, path: &str, lines: Option<usize>) {
        let files = match self {
            Self::Update(m) => &mut m.files,
            Self::Explore(m) => &mut m.files,
            Self::Tidy(m) => &mut m.files,
            Self::None | Self::Batch | Self::Issue(_) | Self::Logs(_) => return,
        };
        if let Some(n) = lines {
            files.insert(path.to_string(), n);
        }
    }

    /// A place an answer names, kept only when code confirms it: a line of
    /// the code raum quoted for an issue, a line of a project file code
    /// counted for an update, the error group's own place.
    fn confirm_place(&self, place: &str) -> Option<String> {
        let place = place.trim().trim_matches('`');
        let at = || {
            let (path, line) = place.rsplit_once(':')?;
            Some((path, line.parse::<usize>().ok().filter(|n| *n > 0)?))
        };
        let kept = match self {
            Self::Issue(m) => {
                at().is_some_and(|(path, line)| m.excerpts.iter().any(|e| e.holds(path, line)))
            }
            Self::Update(m) => at().is_some_and(|(path, line)| {
                path_ok(path) && m.files.get(path).is_some_and(|n| line <= *n)
            }),
            Self::Logs(m) => m.location.as_deref().is_some_and(|loc| {
                loc == place || loc.rsplit_once(':').is_some_and(|(path, _)| path == place)
            }),
            Self::None | Self::Batch | Self::Tidy(_) | Self::Explore(_) => false,
        };
        kept.then(|| place.to_string())
    }
}

/// The relative paths of an answer's `places` (`path:line`), for code to
/// count lines of.
fn place_paths(answer: &Value) -> Vec<String> {
    answer
        .get("places")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|e| e.trim().rsplit_once(':').map(|(p, _)| p.to_string()))
        .filter(|p| path_ok(p))
        .take(MAX_PLACES * 2)
        .collect()
}

/// The step `duty` runs, its prompt opening with `this_run`: the kind's
/// task, what code read for it, and its choices. A tidy pass and an
/// exploration write their own. A step that reads outside text runs with
/// no tools. `None` for a kind that is not one of the five, or material
/// that is not the kind's.
#[must_use]
pub fn job(duty: &Duty, this_run: &str, material: &Material, now_ms: u64) -> Option<StepJob> {
    let spec = spec(duty.kind)?;
    let shown = match (duty.kind, material) {
        (DutyKind::Tidy, Material::Tidy(_)) => return Some(tidy::job(duty, this_run)),
        (DutyKind::Evolve, Material::Explore(m)) => {
            return Some(evolve::job(duty, this_run, m, now_ms));
        }
        (DutyKind::Maintain, Material::Batch) => return maintain::batch::job(duty, this_run),
        (DutyKind::Respond, Material::Issue(m)) => respond::shown(duty, m, now_ms),
        (DutyKind::Maintain, Material::Update(m)) => maintain::shown(duty, m),
        (DutyKind::Operate, Material::Logs(m)) => operate::shown(m),
        _ => return None,
    };
    let mut prompt = format!(
        "{this_run}\n# The task\n{}\n\n{shown}\n# Your job\n{}\n",
        spec.task,
        block!(DUTY, "choose")
    );
    for c in spec.choices {
        let _ = writeln!(prompt, "- `{}`: {}", c.id, c.means);
    }
    let _ = writeln!(prompt, "{}", spec.summary);
    let writes = writes_message(duty.kind);
    if writes {
        let _ = writeln!(prompt, "{MESSAGE}");
    }
    Some(StepJob {
        prompt,
        schema: answer_schema(spec.choices, writes),
        tool_less: spec.outside_text,
    })
}

/// Whether a kind's step writes the message the developer reads
/// (`message`), instead of code putting one together from its answer: an
/// issue and a dependency update. An error in a log keeps its counted line
/// and the step's reading of it.
#[must_use]
pub fn writes_message(kind: DutyKind) -> bool {
    matches!(kind, DutyKind::Respond | DutyKind::Maintain)
}

/// What a step that writes the developer's message is told about it.
pub const MESSAGE: &str = block!(DUTY, "message");

/// The most a message a step wrote may hold.
pub const MAX_MESSAGE_CHARS: usize = 700;

/// A message a step wrote, as it is kept and shown: redacted, its lines
/// tidied and empty ones dropped, cut after the last whole sentence that
/// fits. `None` when nothing is left.
#[must_use]
pub fn message_text(raw: &str) -> Option<String> {
    let lines: Vec<String> = redact_text(raw)
        .lines()
        .map(one_line)
        .filter(|l| !l.is_empty())
        .collect();
    let text = clip_sentences(&lines.join("\n"), MAX_MESSAGE_CHARS);
    (!text.is_empty()).then_some(text)
}

/// The one answer shape's schema, with only the fields `choices` use, and
/// `message` when the step writes what the developer reads.
#[must_use]
pub fn answer_schema(choices: &[Choice], message: bool) -> Value {
    let text = json!({ "type": ["string", "null"] });
    let ids: Vec<&str> = choices.iter().map(|c| c.id).collect();
    let mut properties = serde_json::Map::new();
    let mut required: Vec<&str> = vec!["decision", "summary"];
    properties.insert("decision".into(), json!({ "type": "string", "enum": ids }));
    properties.insert("summary".into(), json!({ "type": "string" }));
    if choices.iter().any(|c| c.reason) {
        required.push("reason");
        properties.insert("reason".into(), text.clone());
    }
    if choices.iter().any(|c| c.places) {
        required.push("places");
        properties.insert(
            "places".into(),
            json!({ "type": "array", "items": { "type": "string" } }),
        );
    }
    if choices.iter().any(|c| c.draft) {
        required.push("draft");
        properties.insert("draft".into(), text);
    }
    if message {
        required.push("message");
        properties.insert("message".into(), json!({ "type": "string" }));
    }
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": required,
        "properties": properties,
    })
}

/// What a step decided, in the one answer shape, as code took it: the
/// decision from the kind's list, one line for the developer, why, the
/// places code confirmed, a draft reply.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Decision {
    /// The choice's id: `answer`, `merge`, `bug`, ….
    pub kind: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// `path:line` (or a path), each one code confirmed. An older row's
    /// single `place` reads as one.
    #[serde(
        alias = "place",
        deserialize_with = "places_of",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub places: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    /// The message the step wrote for the developer, as they read it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Who wrote it: a run that read outside text, or the project only.
    pub origin: Origin,
    /// What it was decided at, where that matters (an update's head).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub sha: String,
}

/// `places` as a list, a single place, or nothing.
fn places_of<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => vec![s],
        Value::Array(a) => a
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    })
}

/// Check an answer against the kind's choices: a decision from its list,
/// a summary, and only the fields that choice keeps, each redacted and
/// clipped; places only where code confirms them.
fn decide(
    spec: &KindSpec,
    answer: &Value,
    material: &Material,
) -> Result<(Decision, &'static Choice), String> {
    let id = answer
        .get("decision")
        .and_then(Value::as_str)
        .map(str::trim);
    let choice: &'static Choice = spec
        .choices
        .iter()
        .find(|c| Some(c.id) == id)
        .ok_or_else(|| "the answer has no decision doppel knows".to_string())?;
    let text = |key: &str| {
        answer
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let line =
        |key: &str, max: usize| text(key).map(|s| clip_sentences(&one_line(&redact_text(s)), max));
    let summary = line("summary", MAX_SUMMARY_CHARS)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "the answer has no summary".to_string())?;
    let mut places: Vec<String> = Vec::new();
    if choice.places {
        for place in answer
            .get("places")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|p| material.confirm_place(p))
        {
            if !places.contains(&place) && places.len() < MAX_PLACES {
                places.push(place);
            }
        }
    }
    let decision = Decision {
        kind: choice.id.to_string(),
        summary,
        reason: choice
            .reason
            .then(|| line("reason", MAX_REASON_CHARS))
            .flatten(),
        places,
        draft: choice
            .draft
            .then(|| text("draft").map(|s| clip(&redact_text(s), MAX_DRAFT_CHARS)))
            .flatten(),
        message: writes_message(spec.kind)
            .then(|| text("message").and_then(message_text))
            .flatten(),
        origin: if spec.outside_text {
            Origin::ModelFromOutsideText
        } else {
            Origin::ModelFromProject
        },
        sha: String::new(),
    };
    Ok((decision, choice))
}

/// "{summary}. I suggest fixing it (src/a.rs:3)." or "{summary}. I suggest
/// declining it: {reason}."
fn proposal(d: &Decision, choice: &Choice) -> String {
    let mut out = format!("{}. {}", d.summary.trim_end_matches('.'), choice.suggest);
    if !d.places.is_empty() {
        let _ = write!(out, " ({})", d.places.join(", "));
    } else if let Some(reason) = &d.reason {
        let _ = write!(out, ": {}", reason.trim_end_matches('.'));
    }
    if !out.ends_with('…') {
        out.push('.');
    }
    out
}

/// Take a step's answer onto its duty: code checks it first, and an answer
/// it cannot use is an error (counted as a failed try). One apply for every
/// kind that decides: the decision checked against the kind's list, every
/// text redacted and clipped, places kept only when code confirms them,
/// who acts next set by the choice, the origin by what the step read; the
/// kind then keeps what is its own. A tidy pass and an exploration take
/// their own answers. Returns what the developer must be told.
pub fn apply_answer(
    duty: &mut Duty,
    answer: &Value,
    material: &Material,
    now_ms: u64,
) -> Result<Vec<Tell>, String> {
    let spec = spec(duty.kind).ok_or_else(|| "doppel cannot take that answer".to_string())?;
    match (duty.kind, material) {
        (DutyKind::Tidy, Material::Tidy(m)) => return tidy::apply_answer(duty, answer, m, now_ms),
        (DutyKind::Evolve, Material::Explore(m)) => {
            return evolve::apply_answer(duty, answer, m, now_ms);
        }
        (DutyKind::Maintain, Material::Batch) => {
            return maintain::batch::apply_answer(duty, answer, now_ms);
        }
        (DutyKind::Respond, Material::Issue(_))
        | (DutyKind::Maintain, Material::Update(_))
        | (DutyKind::Operate, Material::Logs(_)) => {}
        _ => return Err("the step was not shown what it needs".to_string()),
    }
    let (decision, choice) = decide(spec, answer, material)?;
    duty.evidence.push(Evidence {
        source: EvidenceSource::Model,
        at_ms: now_ms,
        text: decision.summary.clone(),
        ..Evidence::default()
    });
    duty.origin = decision.origin;
    duty.state = DutyState::Waiting;
    duty.next_actor = choice.next;
    duty.step = PROPOSED_STEP.to_string();
    duty.retry_at_ms = None;
    // The step's own message is what the developer reads. Code puts a
    // line together from the answer's parts only when the step wrote none
    // (a harness that does not hold a run to the schema).
    if let Some(message) = &decision.message {
        duty.result = Some(one_line(message));
    } else if !choice.suggest.is_empty() {
        duty.result = Some(proposal(&decision, choice));
    }
    Ok(match duty.kind {
        DutyKind::Respond => respond::decided(duty, decision, now_ms),
        DutyKind::Maintain => maintain::decided(duty, decision, now_ms),
        _ => operate::decided(duty, decision, now_ms),
    })
}

/// The duty still waits for the step that was started: live, doppel acting
/// next, at [`ASK_STEP`]. A sync or a click may have moved it on while the
/// run ran; then the run is counted, and its answer or failure is not
/// taken.
#[must_use]
pub fn still_asking(duty: &Duty) -> bool {
    duty.state.is_live() && duty.next_actor == Actor::Doppel && duty.step == ASK_STEP
}

/// A step ran: one more run on the duty, and what it cost.
pub fn count_run(duty: &mut Duty, cost_micros: u64) {
    duty.runs = duty.runs.saturating_add(1);
    duty.spent_micros = duty.spent_micros.saturating_add(cost_micros);
}

/// A step failed: one more try counted, the next after a backoff, and why
/// as evidence. After three, the gate stops it ([`step_gate`]).
pub fn step_failed(duty: &mut Duty, why: &str, now_ms: u64) {
    if duty.result.as_deref() == Some(BUDGET_WAIT) {
        duty.result = None;
    }
    duty.attempts = duty.attempts.saturating_add(1);
    duty.retry_at_ms = Some(now_ms + backoff_ms(duty.attempts));
    let why = clip(&redact_text(&one_line(why)), MAX_SUMMARY_CHARS);
    duty.evidence.push(Evidence {
        source: EvidenceSource::Code,
        at_ms: now_ms,
        text: format!("the closer look failed: {why}"),
        ..Evidence::default()
    });
}

// ---- replies -------------------------------------------------------------

/// The duty's message carries text a model wrote from outside the project
/// (an issue, log lines, the web), or nobody vouches for where it came
/// from: a run that read that reply changes nothing (merge notes, ruling
/// 3), so what the developer said is only recorded, and they decide with
/// the message's ⋯ menu.
#[must_use]
pub fn reply_reads_outside(duty: &Duty) -> bool {
    spec(duty.kind).is_none_or(|s| s.outside_text)
        || !duty.origin.vouched()
        || (duty.kind == DutyKind::Evolve && evolve::EvolveDetail::of(duty).clicked)
}

/// What the developer's reply to a duty's message decides (plan 60 P6.9),
/// on a live duty of the five kinds whose message read no outside text:
/// - agreed: what doppel proposed stands, as the developer's;
/// - wrong: open again, doppel looking next, with their correction as
///   evidence;
/// - not wanted: dropped, where the duty offers Not needed;
/// - already handled: done, "Handled by you.", where it offers Already done;
/// - corrected: its result becomes their words.
///
/// Returns whether it changed the duty. A reply never starts anything,
/// never spends and never grants: no run, no fix, no permission, and the
/// duty's origin, caps and runs stay as they were. A duty opened again
/// waits for the picker and the gate like any other.
pub fn apply_reply(duty: &mut Duty, verdict: VerdictKind, text: Option<&str>, now_ms: u64) -> bool {
    if !duty.state.is_live() || reply_reads_outside(duty) {
        return false;
    }
    let words = text
        .map(|t| clip(&redact_text(&one_line(t)), MAX_SUMMARY_CHARS))
        .filter(|t| !t.is_empty());
    let said = |duty: &mut Duty, line: String| {
        duty.evidence.push(Evidence {
            source: EvidenceSource::Developer,
            at_ms: now_ms,
            text: line,
            ..Evidence::default()
        });
    };
    match verdict {
        VerdictKind::Agreed => {
            if duty.next_actor != Actor::Developer {
                return false;
            }
            let what = duty.result.clone().unwrap_or_else(|| work_title(duty));
            said(duty, format!("You agreed: {}", one_line(&what)));
        }
        // Code made the batch's line from GitHub's lists: there is no step
        // to look again with, so what they said is kept as evidence.
        VerdictKind::Wrong if maintain::batch::is_batch(duty) => {
            said(
                duty,
                words.map_or_else(
                    || "You said this is wrong.".to_string(),
                    |w| format!("You said this is wrong: {w}"),
                ),
            );
        }
        VerdictKind::Wrong => {
            duty.state = DutyState::Open;
            duty.next_actor = Actor::Doppel;
            duty.step = ASK_STEP.to_string();
            duty.retry_at_ms = None;
            duty.result = Some("You said this is wrong; doppel looks again.".to_string());
            said(
                duty,
                words.map_or_else(
                    || "You said this is wrong.".to_string(),
                    |w| format!("You said this is wrong: {w}"),
                ),
            );
        }
        VerdictKind::NotWanted => {
            if !actions(duty).contains(&super::ACTION_DROP) {
                return false;
            }
            duty.state = DutyState::Dropped;
            duty.retry_at_ms = None;
            duty.result = Some("You said it is not wanted.".to_string());
            said(duty, "You said it is not wanted.".to_string());
        }
        VerdictKind::AlreadyHandled => {
            if !actions(duty).contains(&super::ACTION_DONE) {
                return false;
            }
            duty.state = DutyState::Done;
            duty.retry_at_ms = None;
            duty.result = Some("Handled by you.".to_string());
            said(duty, "You said you handled it.".to_string());
        }
        VerdictKind::Corrected => {
            let Some(words) = words else {
                return false;
            };
            duty.result = Some(words.clone());
            said(duty, format!("You corrected it: {words}"));
        }
    }
    true
}

// ---- what the developer sees ---------------------------------------------

/// The duty's plain line: its title, and what is known so far.
#[must_use]
pub fn line(duty: &Duty) -> String {
    let title = work_title(duty);
    match duty.result.as_deref().map(one_line) {
        // A result that opens with the title says it already.
        Some(result) if result.starts_with(title.as_str()) => result,
        Some(result) if !result.is_empty() => format!("{title}. {result}"),
        _ => format!("{title}."),
    }
}

/// The ⋯ entries a live duty of the five kinds offers ([`KindSpec`]'s
/// `actions`). An issue or an update can be marked done or not needed; a
/// tidy pass or an exploration only not needed; an error in a log neither:
/// it closes when the logs stop showing it.
#[must_use]
pub fn actions(duty: &Duty) -> Vec<&'static str> {
    match spec(duty.kind) {
        Some(spec) if duty.state.is_live() => (spec.actions)(duty),
        _ => Vec::new(),
    }
}

/// What a duty's message says: its line ([`line`]).
#[must_use]
pub fn tell(duty: &Duty) -> Tell {
    Tell::of(duty, line(duty))
}

/// What a duty's message says once its step decided: the message the step
/// wrote, as it wrote it, else the duty's line.
#[must_use]
pub fn tell_decided(duty: &Duty, decision: &Decision) -> Tell {
    match &decision.message {
        Some(message) => Tell::of(duty, message.clone()),
        None => tell(duty),
    }
}

/// The duty is no longer owed, quietly: dropped with `why` as its line.
pub fn drop(duty: &mut Duty, why: &str) {
    duty.state = DutyState::Dropped;
    duty.retry_at_ms = None;
    duty.result = Some(why.to_string());
}

/// The developer switched the kind's source off: dropped with the kind's
/// line for it.
pub fn drop_muted(duty: &mut Duty) {
    if let Some(spec) = spec(duty.kind) {
        drop(duty, spec.muted);
    }
}

/// Why the kind refuses what it does not offer, when it says more than
/// "That is not offered here."
#[must_use]
pub fn settle_refusal(duty: &Duty) -> Option<&'static str> {
    (duty.kind == DutyKind::Operate).then_some("An error closes when the logs stop showing it.")
}

// ---- what a duty already follows -----------------------------------------

/// Whether `duty` already follows what a journal fact is about: the fact is
/// its subject or one of its keys; an issue it follows is named in the
/// issues report (`issue:12` ↔ "#12"); the package of an update it follows
/// is named in a Dependabot, alert or audit report (`update:serde` ↔
/// "`serde`"), or its pull request in the Dependabot report
/// (`update:pr-31` ↔ "#31").
#[must_use]
pub fn covers(duty: &Duty, fact_key: &str, fact_text: &str) -> bool {
    if duty.subject == fact_key || duty.anchor.keys.iter().any(|k| k == fact_key) {
        return true;
    }
    let watch = watch_of(fact_key);
    match duty.kind {
        DutyKind::Respond => {
            watch == WATCH_ISSUES
                && duty
                    .subject
                    .strip_prefix("issue:")
                    .and_then(|n| n.parse::<u64>().ok())
                    .is_some_and(|n| names_number(fact_text, n))
        }
        DutyKind::Maintain => {
            let Some(what) = duty.subject.strip_prefix("update:") else {
                return false;
            };
            if let Some(pr) = what.strip_prefix("pr-") {
                watch == WATCH_DEPENDABOT_PRS
                    && pr.parse::<u64>().is_ok_and(|n| names_number(fact_text, n))
            } else {
                matches!(
                    watch,
                    WATCH_DEPENDABOT_PRS | WATCH_SECURITY_ALERTS | WATCH_AUDIT
                ) && names_word(fact_text, what)
            }
        }
        _ => false,
    }
}

/// The live duty of the five kinds that already follows this journal fact,
/// the oldest first ([`covers`]). A look is shown the entry as already
/// followed, and code reads it as followed whatever the look's ops say.
#[must_use]
pub fn followed_by(duties: &[Duty], fact_key: &str, fact_text: &str) -> Option<String> {
    duties
        .iter()
        .filter(|d| d.state.is_live() && spec(d.kind).is_some())
        .filter(|d| covers(d, fact_key, fact_text))
        .min_by_key(|d| (d.created_at_ms, d.id.clone()))
        .map(|d| d.id.clone())
}

/// `text` names `#n`, and not `#n0`.
fn names_number(text: &str, n: u64) -> bool {
    let needle = format!("#{n}");
    text.match_indices(&needle).any(|(at, _)| {
        !text[at + needle.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    })
}

/// `text` names `word` on its own, any case: not inside a longer name
/// (`serde` is not named by `serde_json`).
fn names_word(text: &str, word: &str) -> bool {
    let word = word.to_lowercase();
    if word.is_empty() {
        return false;
    }
    let text = text.to_lowercase();
    let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '@');
    text.match_indices(&word).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        !before.is_some_and(part) && !after.is_some_and(|c| part(c) && c != '.')
    })
}

/// `text` within `max` characters, cut after its last whole sentence that
/// fits; mid-sentence ([`clip`]) only when not even the first one does.
pub(super) fn clip_sentences(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    let end = head
        .rmatch_indices(['.', '!', '?'])
        .find(|(at, _)| head[at + 1..].starts_with([' ', '\n']))
        .map(|(at, _)| at + 1);
    match end {
        Some(end) => head[..end].to_string(),
        None => clip(text, max),
    }
}

pub(super) fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

// ---- memory --------------------------------------------------------------

/// What the five kinds remember between their duties, on the ledger.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkMemory {
    /// Issues opened before this are the backlog, not followed.
    pub respond_since_ms: u64,
    /// The GitHub login of whoever runs raum (`gh api user`), cached.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub viewer_login: String,
    /// Whether they may close issues in the repository, and when that was
    /// last read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub viewer_can_close: Option<bool>,
    pub viewer_checked_ms: u64,
    /// Whether the developer was told that they cannot close issues, so
    /// doppel follows none (said once, again after they could).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub respond_unable_told: bool,
    /// Issues read but not followed: number → their `updatedAt` when read,
    /// so an unchanged one is not read again. Only issues still open are
    /// kept.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub respond_seen: BTreeMap<u64, u64>,
    /// When doppel first saw the project, for the first tidy pass.
    pub tidy_first_seen_ms: u64,
    /// When the last tidy pass was due; the next is counted from it.
    pub tidy_last_ms: u64,
    /// When an exploration was last offered.
    pub evolve_last_offer_ms: u64,
    /// When the last exploration worked. `None` until it was first read
    /// from the ledger's old `last_ideas_ms` ([`evolve::seed_done`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evolve_done_ms: Option<u64>,
    /// Explorations the developer started with a click: like an
    /// investigation they asked for, trust counts them (`trust::Capability`).
    #[serde(skip_serializing_if = "is_zero")]
    pub explore_clicks: u32,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl WorkMemory {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}
