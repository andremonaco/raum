//! The overview message (plan 25 §3.11): how doppel understands a project,
//! posted once by code when its first study converged (or, after studies
//! kept failing, from the files alone), with the one check question opened
//! in the same change. Later notes for where it runs, how it is watched and
//! its releases, the occasional question about a gap (§3.13), and the
//! read-only settings view. Code decides when and writes every word;
//! nothing a model writes decides either.

use serde::Serialize;

use super::state::{NowLine, OperateSight, SightInput, StageSight, stage_sights};
use super::{
    CheckQuestion, Cite, Entry, FAILED_STUDIES_BEFORE_FALLBACK, GAP_QUESTION_GAP_MS, Hints,
    LifeStage, PartRef, SAME_GAP_QUESTION_MS, SlotState, Understanding, open_check_question,
    parse_slot,
};
use crate::doppel::duty::operate::operate_sight;
use crate::doppel::hydrate::HydrationRead;
use crate::doppel::knowledge::ProbeStatus;
use crate::doppel::model::Ledger;
use crate::doppel::origin::Origin;
use crate::doppel::situation::{DAY_MS, day_label};
use crate::doppel::sources::SourceView;
use crate::session_ref::kind_label;

/// "Right now" lines in the overview.
pub const NOW_IN_OVERVIEW: usize = 4;
/// "I cannot see" items before "and n more".
pub const NOT_SEEN_IN_OVERVIEW: usize = 5;
/// "I could not find" items.
pub const GAPS_IN_OVERVIEW: usize = 4;
/// Why a files-only overview could not read more, when nobody said.
pub const READING_FAILED: &str = "my reading kept failing";

/// The stages a later study speaks up about when they change, and the only
/// ones a gap question asks about.
pub const NOTED_STAGES: [LifeStage; 3] =
    [LifeStage::Deploy, LifeStage::Observe, LifeStage::Release];

/// Which overview is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverviewDue {
    /// A study converged.
    Studied,
    /// Studies kept failing: what the files alone show.
    FilesOnly,
}

/// The overview due now, if any: once after the first study converged;
/// again when the owner asked to study again (`study_again`), or when the
/// one before was from the files alone; from the files alone after
/// [`FAILED_STUDIES_BEFORE_FALLBACK`] failed studies, so a project cannot
/// stay without an overview forever.
pub fn overview_due(u: &Understanding, study_again: bool) -> Option<OverviewDue> {
    let shown = u.overview.shown_ms > 0;
    if u.round.converged_ms > 0 && (!shown || study_again || u.overview.files_only) {
        return Some(OverviewDue::Studied);
    }
    (!shown && u.round.failed >= FAILED_STUDIES_BEFORE_FALLBACK).then_some(OverviewDue::FilesOnly)
}

/// What a study read, in the owner's words: "12 docs, 40 chats (25 Claude
/// Code, 15 Codex) and 9 infrastructure files". Empty when it read nothing.
pub fn listed(read: &HydrationRead) -> String {
    let mut parts = Vec::new();
    if read.docs > 0 {
        parts.push(count(read.docs, "doc", "docs"));
    }
    let chats = read.session_count();
    if chats > 0 {
        let each: Vec<String> = match read.sessions.as_slice() {
            [(kind, _)] => vec![kind_label(*kind).to_string()],
            many => many
                .iter()
                .map(|(kind, n)| format!("{n} {}", kind_label(*kind)))
                .collect(),
        };
        parts.push(format!(
            "{} ({})",
            count(chats, "chat", "chats"),
            each.join(", ")
        ));
    }
    if read.infra_files > 0 {
        parts.push(count(
            read.infra_files,
            "infrastructure file",
            "infrastructure files",
        ));
    }
    match parts.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn count(n: u32, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// What the overview says besides the model.
#[derive(Debug)]
pub struct OverviewInput<'a> {
    pub project: &'a str,
    /// What the study read ([`listed`]); empty when it read nothing.
    pub listed: &'a str,
    /// Why the study could not finish, for the overview from the files
    /// alone.
    pub files_only: Option<&'a str>,
    pub hints: &'a Hints,
    pub sights: &'a [StageSight],
    pub observe_off: bool,
    pub now_ms: u64,
}

/// The overview's text (plan 25 §3.11, exact).
pub fn overview_text(ledger: &Ledger, input: &OverviewInput<'_>) -> String {
    let u = &ledger.understanding;
    let project = input.project;
    let mut lines = vec![match input.files_only {
        Some(reason) => {
            format!("I could not finish reading {project} ({reason}). This is what its files show.")
        }
        None if input.listed.is_empty() => {
            format!("I looked {project} over. This is how I understand it.")
        }
        None => format!(
            "I read {}. This is how I understand {project}.",
            input.listed
        ),
    }];
    lines.push(String::new());
    for stage in LifeStage::ALL {
        lines.push(format!(
            "{}: {}",
            stage.label(),
            u.stage_line(stage, input.hints, input.now_ms)
        ));
    }
    lines.push(String::new());

    // Each stage puts its failures first; across stages they come first too.
    let mut now: Vec<&NowLine> = input.sights.iter().flat_map(|s| &s.now).collect();
    now.sort_by_key(|l| !l.failure);
    if !now.is_empty() {
        let shown: Vec<&str> = now
            .iter()
            .take(NOW_IN_OVERVIEW)
            .map(|l| l.text.as_str())
            .collect();
        lines.push(format!("Right now: {}.", shown.join("; ")));
    }
    let can: Vec<&str> = Understanding::can_see(input.sights)
        .into_iter()
        .map(|s| s.what.as_str())
        .collect();
    if !can.is_empty() {
        lines.push(format!("I can see: {}.", can.join(", ")));
    }
    let cannot: Vec<String> = input
        .sights
        .iter()
        .flat_map(|s| &s.sights)
        .filter_map(super::Sight::not_seen_label)
        .collect();
    if !cannot.is_empty() {
        let mut shown: Vec<String> = cannot.iter().take(NOT_SEEN_IN_OVERVIEW).cloned().collect();
        let more = cannot.len().saturating_sub(NOT_SEEN_IN_OVERVIEW);
        if more > 0 {
            shown.push(format!("and {more} more"));
        }
        let text = shown.join(", ");
        lines.push(format!("I cannot see: {text}."));
    }
    // What nobody has found; a slot found but unsure or disputed is in its
    // stage line already.
    let missing: Vec<&str> = u
        .gaps(input.hints, input.now_ms)
        .into_iter()
        .filter(|g| {
            matches!(
                g.state,
                SlotState::Empty | SlotState::Unread | SlotState::Missed { .. }
            )
        })
        .map(|g| g.slot.missing)
        .take(GAPS_IN_OVERVIEW)
        .collect();
    if !missing.is_empty() {
        lines.push(format!(
            "I could not find: {}. If you know, tell me in a reply.",
            missing.join("; ")
        ));
    }
    if input.observe_off {
        lines
            .push("Checks are switched off for this project, so I will not ask to run any.".into());
    } else if u.question.is_none()
        && !ledger
            .knowledge
            .probes
            .iter()
            .any(|p| p.status == ProbeStatus::Allowed && p.paused.is_none())
    {
        lines.push("There is nothing I need to run to keep an eye on it.".into());
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

/// Everything [`prepare_overview`] needs from outside the ledger.
#[derive(Debug)]
pub struct OverviewContext<'a> {
    pub project: &'a str,
    /// Why the last study failed, for an overview from the files alone.
    pub failure: Option<&'a str>,
    /// [`super::study::kept_hints`].
    pub hints: &'a Hints,
    /// The project's sources, muted only by what the developer switched
    /// off.
    pub sources: &'a [SourceView],
    pub observe_off: bool,
    pub offset_min: i32,
}

/// Take the overview that is `due` (plan 25 §3.11), in one change: the
/// facts the model now holds leave the knowledge
/// ([`Ledger::retire_model_topics`]), the check question opens (not while
/// checks are off, or when nothing is wanted), the project is ready
/// ([`Understanding::ready`]), and the lines a later study compares with
/// are kept. Returns the text to post; the caller sets `overview.seq` once
/// the row is written, and restores the ledger if it could not be.
pub fn prepare_overview(
    ledger: &mut Ledger,
    due: OverviewDue,
    ctx: &OverviewContext<'_>,
    now: u64,
) -> String {
    ledger.retire_model_topics(now);
    let files_only = due == OverviewDue::FilesOnly;
    ledger.understanding.overview.files_only = files_only;
    open_check_question(ledger, ctx.observe_off, now);
    let knowledge = &ledger.knowledge;
    let operate = |part: &PartRef<'_>| -> Option<OperateSight> { operate_sight(part, knowledge) };
    let sights = stage_sights(&SightInput {
        ledger,
        sources: ctx.sources,
        observe_off: ctx.observe_off,
        operate: &operate,
        now_ms: now,
        offset_min: ctx.offset_min,
    });
    let listed = ledger.understanding.round.listed.clone();
    let text = overview_text(
        ledger,
        &OverviewInput {
            project: ctx.project,
            listed: &listed,
            files_only: files_only.then(|| ctx.failure.unwrap_or(READING_FAILED)),
            hints: ctx.hints,
            sights: &sights,
            observe_off: ctx.observe_off,
            now_ms: now,
        },
    );
    let noted = noted_lines(&ledger.understanding, ctx.hints, now);
    let overview = &mut ledger.understanding.overview;
    overview.announced = noted;
    overview.shown_ms = now.max(1);
    overview.seq = None;
    text
}

/// Stage key → stage line of [`NOTED_STAGES`].
fn noted_lines(
    u: &Understanding,
    hints: &Hints,
    now: u64,
) -> std::collections::BTreeMap<String, String> {
    NOTED_STAGES
        .into_iter()
        .map(|stage| (stage.key().to_string(), u.stage_line(stage, hints, now)))
        .collect()
}

/// After a later study (plan 25 §3.11): one row for what changed of where
/// it runs, how it is watched and its releases since the owner was last
/// told, recorded as told. Other stages change silently; the settings view
/// shows them. `None` before the overview or when nothing of these changed.
pub fn later_note(ledger: &mut Ledger, hints: &Hints, now: u64) -> Option<String> {
    let u = &mut ledger.understanding;
    if !u.ready() {
        return None;
    }
    let mut lines = Vec::new();
    for stage in NOTED_STAGES {
        let line = u.stage_line(stage, hints, now);
        let told = u.overview.announced.get(stage.key());
        if told == Some(&line) {
            continue;
        }
        let head = match stage {
            LifeStage::Deploy => "Where it runs changed",
            LifeStage::Observe => "How it is watched changed",
            _ => "Releases changed",
        };
        lines.push(format!("{head}: {line}."));
        u.overview.announced.insert(stage.key().to_string(), line);
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The one gap question due now, if any (plan 25 §3.13), recorded as
/// asked: a day after the overview at the soonest, so the owner is not
/// asked two things the same day; at most one per [`GAP_QUESTION_GAP_MS`];
/// never the same slot within [`SAME_GAP_QUESTION_MS`]; only about where
/// it runs, how it is watched or its releases; only for a project something
/// runs for or people rely on. Answered by a reply; it has no buttons.
pub fn gap_question(ledger: &mut Ledger, hints: &Hints, project: &str, now: u64) -> Option<String> {
    let u = &ledger.understanding;
    if !u.ready()
        || now.saturating_sub(u.overview.shown_ms) < DAY_MS
        || (u.last_gap_question_ms > 0
            && now.saturating_sub(u.last_gap_question_ms) < GAP_QUESTION_GAP_MS)
    {
        return None;
    }
    if !ledger.situation.operated(now) && !ledger.situation.release_supported() {
        return None;
    }
    let gap = u.gaps(hints, now).into_iter().find(|g| {
        NOTED_STAGES.contains(&g.stage)
            && u.gap_asked
                .get(&g.slot.kind())
                .is_none_or(|at| now.saturating_sub(*at) >= SAME_GAP_QUESTION_MS)
    })?;
    let u = &mut ledger.understanding;
    u.gap_asked.insert(gap.slot.kind(), now);
    u.last_gap_question_ms = now;
    Some(format!(
        "I still do not know {} for {project}. If you tell me, I will note it.",
        gap.slot.missing
    ))
}

// ── The settings view (plan 25 §3.15) ───────────────────────────────────

/// How doppel understands a project, for the project's settings: read-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnderstandingView {
    pub stages: Vec<StageView>,
    /// What a study in progress is doing, else `None`.
    pub studying: Option<String>,
    /// When the overview was shown; `None` before it.
    pub overview_ms: Option<u64>,
    pub files_only: bool,
    pub question: Option<CheckQuestion>,
}

/// One stage of [`UnderstandingView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageView {
    /// [`LifeStage::key`].
    pub stage: &'static str,
    pub label: &'static str,
    pub line: String,
    pub entries: Vec<EntryView>,
    pub now: Vec<String>,
    pub sights: Vec<SightView>,
    /// The owner's words for each gap of the stage.
    pub gaps: Vec<String>,
    /// Releases: the steps the owner approved (plan 25 §3.18).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipe: Option<RecipeView>,
}

/// The release steps later releases are checked against, for the settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipeView {
    pub learned_from: String,
    /// Each step as code saw it hold last ("Release passed in 14 min (run
    /// 812)").
    pub steps: Vec<String>,
}

/// One entry of [`StageView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryView {
    pub id: String,
    pub slot: String,
    /// The slot in the owner's words ("where it runs").
    pub slot_label: &'static str,
    pub text: String,
    pub absent: bool,
    /// Rendered: `path:line`, "a Codex chat on 4 Dec", "you said so on
    /// 4 Dec", "you added it".
    pub cites: Vec<String>,
    pub origin: Origin,
    /// Code or the developer can stand behind it ([`Entry::confirmed`]).
    pub verified: bool,
    pub stale: bool,
}

/// One sight of [`StageView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SightView {
    pub what: String,
    /// `allowed` | `waiting` | `not_possible` | `unknown`.
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// The settings view of `ledger`'s model, with `sights` from
/// [`stage_sights`] and `hints` from [`super::study::kept_hints`].
pub fn understanding_view(
    ledger: &Ledger,
    sights: &[StageSight],
    hints: &Hints,
    studying: Option<String>,
    now: u64,
    offset_min: i32,
) -> UnderstandingView {
    let u = &ledger.understanding;
    let gaps = u.gaps(hints, now);
    let stages = LifeStage::ALL
        .into_iter()
        .map(|stage| {
            let sight = sights.iter().find(|s| s.stage == stage);
            StageView {
                stage: stage.key(),
                label: stage.label(),
                line: u.stage_line(stage, hints, now),
                entries: u
                    .entries
                    .iter()
                    .filter(|e| e.stage == stage)
                    .map(|e| entry_view(e, now, offset_min))
                    .collect(),
                now: sight
                    .map(|s| s.now.iter().map(|l| l.text.clone()).collect())
                    .unwrap_or_default(),
                sights: sight
                    .map(|s| {
                        s.sights
                            .iter()
                            .map(|x| SightView {
                                what: x.what.clone(),
                                status: x.status.key(),
                                why: x.status.why().map(str::to_string),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                gaps: gaps
                    .iter()
                    .filter(|g| g.stage == stage)
                    .map(|g| g.line.clone())
                    .collect(),
                recipe: u
                    .approved_recipe()
                    .filter(|r| r.stage == stage)
                    .map(|r| RecipeView {
                        learned_from: r.learned_from.clone(),
                        steps: r.steps.iter().map(|s| s.evidence.clone()).collect(),
                    }),
            }
        })
        .collect();
    UnderstandingView {
        stages,
        studying,
        overview_ms: (u.overview.shown_ms > 0).then_some(u.overview.shown_ms),
        files_only: u.overview.files_only,
        question: u.question.clone(),
    }
}

fn entry_view(e: &Entry, now: u64, offset_min: i32) -> EntryView {
    let day = |ms: u64| day_label(ms, now, offset_min);
    EntryView {
        id: e.id.clone(),
        slot: e.slot.clone(),
        slot_label: parse_slot(&e.kind()).map_or("", |s| s.missing),
        text: e.text.clone(),
        absent: e.absent,
        cites: e
            .cites
            .iter()
            .map(|c| match c {
                Cite::File { path, line, .. } => format!("{path}:{line}"),
                Cite::Chat { harness, at_ms } => format!("a {harness} chat on {}", day(*at_ms)),
                // A fact the developer added before the model held it.
                Cite::Message { seq: 0 } => "you added it".to_string(),
                Cite::Message { .. } => format!("you said so on {}", day(e.at_ms)),
            })
            .collect(),
        origin: e.origin,
        verified: e.confirmed(),
        stale: e.stale,
    }
}

#[cfg(test)]
mod tests;
