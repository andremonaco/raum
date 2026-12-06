//! Release recipes (plan 25 §3.18, U9): how a release went, checked next
//! time.
//!
//! After a release goes well, code writes down the steps it observed as a
//! [`Recipe`]: the tag, each workflow that passed on it, the published
//! release. The owner approves it with one click ([`answer`]); nothing else
//! does. At the next release code follows it as a checklist ([`follow`]),
//! as a duty of its own kind ([`DutyKind::Recipe`]: code only, no model
//! step, free), and says which step first no longer held.
//!
//! No model writes or changes a recipe, and every step is something raum
//! already observes. Releases only; deploy recipes (a deployment and the
//! first healthy check after it) come later in the same shape.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{EntryDraft, LifeStage, Understanding, parse_slot};
use crate::doppel::duty::{Actor, Duty, DutyKind, DutyState, Evidence, EvidenceSource, NewDuty};
use crate::doppel::model::Refusal;
use crate::doppel::origin::Origin;
use crate::doppel::situation::{Change, DAY_MS, clean_label, clip, hex6};
use crate::usage::time::parse_rfc3339_ms;

/// Recipes kept per project.
pub const MAX_RECIPES: usize = 4;
/// A declined recipe keeps another from being proposed this long.
pub const DECLINED_BLOCKS_MS: u64 = 90 * DAY_MS;
/// How often a release that is not finished is read again.
pub const RECIPE_POLL_MS: u64 = 20 * MINUTE_MS;
/// Workflows kept per recipe.
pub const MAX_WORKFLOWS: usize = 6;
/// The duty step while a release is followed.
pub const STEP_FOLLOW: &str = "follow";

const MINUTE_MS: u64 = 60 * 1000;
/// A step's window: twice what was observed, at least this…
const MIN_WINDOW_MS: u64 = 15 * MINUTE_MS;
/// …and at most a day. A release whose steps took longer is not proposed.
const MAX_WINDOW_MS: u64 = DAY_MS;
/// Conclusions that say a workflow did not run its jobs on the tag: such a
/// run is not a step.
const NOT_RUN: &[&str] = &["skipped", "neutral"];

/// Where a recipe stands. Only the owner's Allow click makes it Approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeStatus {
    /// Asked about, not answered yet.
    #[default]
    Proposed,
    /// The owner clicked Allow: later releases are checked against it.
    Approved,
    /// The owner said no (a click, or a chat turn taking it back).
    Declined,
}

/// What one step is.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StepKind {
    /// A tag of the recipe's shape (`v` and a digit for `v1.2.0`).
    #[default]
    Tagged,
    /// A run of this workflow on the tag concluded success.
    WorkflowPassed { workflow: String },
    /// A GitHub release of the tag, not a draft, with at least this many
    /// assets.
    Published { assets: u32 },
    /// Written by a newer raum: a recipe with one is not followed.
    #[serde(other)]
    Other,
}

/// One step of a recipe, as last seen holding.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecipeStep {
    pub kind: StepKind,
    /// How long after the tag it may take: twice what was observed, at
    /// least 15 minutes, at most a day.
    pub within_ms: u64,
    /// How long after the tag it took when it last held.
    pub took_ms: u64,
    /// Code-made: "Release passed in 14 min (run 812)".
    pub evidence: String,
    /// The tag it last held at.
    pub revision: String,
    pub held_ms: u64,
}

/// How a release of the project is made, as code observed it once.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Recipe {
    /// `r` + six hex characters of the stage and `learned_from`.
    pub id: String,
    pub stage: LifeStage,
    pub status: RecipeStatus,
    /// The tag it was observed on.
    pub learned_from: String,
    pub steps: Vec<RecipeStep>,
    pub at_ms: u64,
    /// The owner's Allow click; 0 while it was never approved.
    pub approved_ms: u64,
    pub declined_ms: u64,
    /// The `release.process` entry the approval wrote.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub entry: String,
}

impl Recipe {
    /// Asked about, or checked against: what a chat turn may decline.
    #[must_use]
    pub fn live(&self) -> bool {
        matches!(self.status, RecipeStatus::Proposed | RecipeStatus::Approved)
    }

    /// Every step is one this build can check.
    #[must_use]
    pub fn followable(&self) -> bool {
        !self.steps.is_empty() && self.steps.iter().all(|s| s.kind != StepKind::Other)
    }

    /// Whether `tag` is a later release of the same shape: the same text
    /// before the first digit, and a digit after it.
    #[must_use]
    pub fn fits(&self, tag: &str) -> bool {
        let shape = tag_shape(&self.learned_from);
        tag != self.learned_from
            && tag
                .strip_prefix(shape)
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    }

    /// The code-made question under a proposed recipe (exact).
    #[must_use]
    pub fn question(&self) -> String {
        let steps: Vec<&str> = self.steps.iter().map(|s| s.evidence.as_str()).collect();
        format!(
            "I saw how {} was released: {}. Shall I check the next release against these steps \
             and tell you which one does not happen?",
            self.learned_from,
            steps.join("; ")
        )
    }

    /// The `release.process` sentence its approval writes.
    fn process_text(&self) -> String {
        let steps: Vec<&str> = self.steps.iter().map(|s| s.evidence.as_str()).collect();
        format!("Released like {}: {}.", self.learned_from, steps.join("; "))
    }

    fn workflows(&self) -> BTreeSet<&str> {
        self.steps
            .iter()
            .filter_map(|s| match &s.kind {
                StepKind::WorkflowPassed { workflow } => Some(workflow.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// The text of a tag before its first digit (`v` for `v1.2.0`).
fn tag_shape(tag: &str) -> &str {
    tag.find(|c: char| c.is_ascii_digit())
        .map_or(tag, |at| &tag[..at])
}

// ---- What is observed ------------------------------------------------------

/// The release of one tag, from `gh release view {tag} --json
/// tagName,publishedAt,isDraft,isPrerelease,assets`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TagRelease {
    pub published_ms: u64,
    pub draft: bool,
    pub prerelease: bool,
    pub assets: u32,
}

/// One workflow run on a tag, from `gh run list --branch {tag} --json
/// workflowName,status,conclusion,headSha,number,createdAt,updatedAt`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TagRun {
    pub workflow: String,
    pub status: String,
    pub conclusion: String,
    pub head_sha: String,
    pub number: u64,
    pub created_ms: u64,
    pub updated_ms: u64,
}

/// What one tag's release looked like, read only when the inventory sees a
/// tag newer than the last one followed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReleaseObservation {
    pub tag: String,
    /// `None`: no release of the tag (yet).
    pub release: Option<TagRelease>,
    pub runs: Vec<TagRun>,
}

impl ReleaseObservation {
    /// When the release started: its first run, else its publication.
    #[must_use]
    pub fn start_ms(&self) -> u64 {
        self.runs
            .iter()
            .map(|r| r.created_ms)
            .chain(self.release.as_ref().map(|r| r.published_ms))
            .filter(|&t| t > 0)
            .min()
            .unwrap_or(0)
    }

    /// The newest run of each workflow (a re-run replaces the first).
    fn newest_runs(&self) -> Vec<&TagRun> {
        let mut newest: Vec<&TagRun> = Vec::new();
        for run in &self.runs {
            match newest.iter_mut().find(|r| r.workflow == run.workflow) {
                Some(kept) if (run.created_ms, run.number) > (kept.created_ms, kept.number) => {
                    *kept = run;
                }
                Some(_) => {}
                None => newest.push(run),
            }
        }
        newest
    }

    fn published(&self) -> Option<&TagRelease> {
        self.release
            .as_ref()
            .filter(|r| !r.draft && !r.prerelease && r.published_ms > 0)
    }

    /// Nothing about it will change any more: every run finished and the
    /// release is published, or a day has passed since it started.
    #[must_use]
    pub fn settled(&self, now_ms: u64) -> bool {
        let start = self.start_ms();
        let done = self.published().is_some()
            && self.newest_runs().iter().all(|r| r.status == "completed");
        done || (start > 0 && now_ms >= start.saturating_add(MAX_WINDOW_MS))
    }
}

/// [`TagRelease`] from `gh release view --json`. `None` when it is not one.
#[must_use]
pub fn parse_tag_release(json: &Value) -> Option<TagRelease> {
    json.get("tagName").and_then(Value::as_str)?;
    Some(TagRelease {
        published_ms: time_at(json, "publishedAt"),
        draft: json
            .get("isDraft")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        prerelease: json
            .get("isPrerelease")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        assets: json
            .get("assets")
            .and_then(Value::as_array)
            .map_or(0, |a| u32::try_from(a.len()).unwrap_or(u32::MAX)),
    })
}

/// [`TagRun`]s from `gh run list --json`: the workflow name, its state,
/// commit and times only.
#[must_use]
pub fn parse_tag_runs(json: &Value) -> Vec<TagRun> {
    let text = |r: &Value, field: &str| {
        r.get(field)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
    };
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let workflow = clean_label(r.get("workflowName").and_then(Value::as_str)?);
            (!workflow.is_empty()).then(|| TagRun {
                workflow,
                status: text(r, "status"),
                conclusion: text(r, "conclusion"),
                head_sha: r
                    .get("headSha")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                number: r.get("number").and_then(Value::as_u64).unwrap_or(0),
                created_ms: time_at(r, "createdAt"),
                updated_ms: time_at(r, "updatedAt"),
            })
        })
        .collect()
}

fn time_at(value: &Value, field: &str) -> u64 {
    value
        .get(field)
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ms)
        .and_then(|ms| u64::try_from(ms).ok())
        .unwrap_or(0)
}

// ---- Proposed --------------------------------------------------------------

/// "14 min", "1 h", "2 h 5 min".
fn span(ms: u64) -> String {
    let minutes = ms.div_ceil(MINUTE_MS).max(1);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

fn window(took_ms: u64) -> u64 {
    took_ms
        .saturating_mul(2)
        .clamp(MIN_WINDOW_MS, MAX_WINDOW_MS)
}

fn assets_word(n: u32) -> String {
    if n == 1 {
        "1 asset".to_string()
    } else {
        format!("{n} assets")
    }
}

fn step(kind: StepKind, evidence: String, tag: &str, start: u64, held: u64) -> RecipeStep {
    let took = held.saturating_sub(start);
    RecipeStep {
        within_ms: if kind == StepKind::Tagged {
            0
        } else {
            window(took)
        },
        took_ms: took,
        kind,
        evidence,
        revision: tag.to_string(),
        held_ms: held,
    }
}

/// The steps of a release that went well: published (not a draft or a
/// prerelease), at least one workflow on its tag, every workflow that ran
/// passed, and all of it within a day of the start. `None` otherwise.
fn clean_steps(obs: &ReleaseObservation) -> Option<Vec<RecipeStep>> {
    let tag = clean_label(&obs.tag);
    let release = obs.published()?;
    let start = obs.start_ms();
    if tag.is_empty() || start == 0 {
        return None;
    }
    let mut runs: Vec<&TagRun> = obs
        .newest_runs()
        .into_iter()
        .filter(|r| !NOT_RUN.contains(&r.conclusion.as_str()))
        .collect();
    let passed =
        |r: &&TagRun| r.status == "completed" && r.conclusion == "success" && r.updated_ms > 0;
    if runs.is_empty() || runs.len() > MAX_WORKFLOWS || !runs.iter().all(passed) {
        return None;
    }
    runs.sort_by(|a, b| {
        a.updated_ms
            .cmp(&b.updated_ms)
            .then(a.workflow.cmp(&b.workflow))
    });
    let within_a_day = |t: u64| t.saturating_sub(start) <= MAX_WINDOW_MS;
    if !runs.iter().all(|r| within_a_day(r.updated_ms)) || !within_a_day(release.published_ms) {
        return None;
    }
    let mut steps = vec![step(
        StepKind::Tagged,
        format!("tagged {tag}"),
        &tag,
        start,
        start,
    )];
    for run in runs {
        let took = run.updated_ms.saturating_sub(start);
        steps.push(step(
            StepKind::WorkflowPassed {
                workflow: run.workflow.clone(),
            },
            format!(
                "{} passed in {} (run {})",
                run.workflow,
                span(took),
                run.number
            ),
            &tag,
            start,
            run.updated_ms,
        ));
    }
    let took = release.published_ms.saturating_sub(start);
    steps.push(step(
        StepKind::Published {
            assets: release.assets,
        },
        format!(
            "published with {}, {} after the tag",
            assets_word(release.assets),
            span(took)
        ),
        &tag,
        start,
        release.published_ms,
    ));
    Some(steps)
}

/// Every step of `old` holds in `new` except one workflow that is gone,
/// and `new` passed a workflow `old` does not name: a renamed workflow.
fn changed_shape(old: &Recipe, new: &[RecipeStep]) -> bool {
    let before = old.workflows();
    let after: BTreeSet<&str> = new
        .iter()
        .filter_map(|s| match &s.kind {
            StepKind::WorkflowPassed { workflow } => Some(workflow.as_str()),
            _ => None,
        })
        .collect();
    before.difference(&after).count() == 1 && after.difference(&before).count() > 0
}

/// A recipe from a release that went well, to ask the owner about.
///
/// Proposed when every observed step succeeded within a day of the start,
/// and no recipe of the stage is Proposed, none was Declined in the last
/// 90 days and none is Approved. While one is Approved, only a release that
/// held every step but one renamed workflow proposes an update; the old one
/// stays until the owner approves the new one. The caller proposes only
/// after the overview ([`Understanding::ready`]).
#[must_use]
pub fn propose_recipe(obs: &ReleaseObservation, existing: &[Recipe], now: u64) -> Option<Recipe> {
    let stage = LifeStage::Release;
    let steps = clean_steps(obs)?;
    let of_stage = || existing.iter().filter(|r| r.stage == stage);
    let blocked = of_stage().any(|r| {
        r.status == RecipeStatus::Proposed
            || (r.status == RecipeStatus::Declined
                && now.saturating_sub(r.declined_ms) < DECLINED_BLOCKS_MS)
    });
    let tag = clean_label(&obs.tag);
    let id = recipe_id(stage, &tag);
    if blocked || existing.iter().any(|r| r.id == id) {
        return None;
    }
    if let Some(approved) = of_stage().find(|r| r.status == RecipeStatus::Approved)
        && !changed_shape(approved, &steps)
    {
        return None;
    }
    Some(Recipe {
        id,
        stage,
        status: RecipeStatus::Proposed,
        learned_from: tag,
        steps,
        at_ms: now,
        ..Recipe::default()
    })
}

fn recipe_id(stage: LifeStage, tag: &str) -> String {
    format!("r{}", hex6(&format!("{}\0{tag}", stage.key())))
}

/// Keep a new recipe, at most [`MAX_RECIPES`]: the oldest declined ones
/// make way first, then the oldest proposed; an approved one never does.
pub fn keep(u: &mut Understanding, recipe: Recipe) -> bool {
    while u.recipes.len() >= MAX_RECIPES {
        let oldest = |status| {
            u.recipes
                .iter()
                .enumerate()
                .filter(|(_, r)| r.status == status)
                .min_by_key(|(_, r)| r.at_ms)
                .map(|(i, _)| i)
        };
        let Some(at) = oldest(RecipeStatus::Declined).or_else(|| oldest(RecipeStatus::Proposed))
        else {
            return false;
        };
        u.recipes.remove(at);
    }
    u.recipes.push(recipe);
    true
}

// ---- The owner's answer ----------------------------------------------------

/// The owner's click under a proposed recipe: what was recorded and the
/// line for the thread.
#[derive(Debug, Clone, PartialEq)]
pub struct RecipeAnswered {
    pub change: Change,
}

/// The owner's click: Allow approves the proposed recipe `id` (and replaces
/// an approved one of its stage, whose `release.process` entry goes with
/// it), Not this one declines it. The only way a recipe becomes Approved:
/// no op, effect or model output calls it. `NotFound` unless `id` is
/// proposed.
pub fn answer(
    u: &mut Understanding,
    id: &str,
    allow: bool,
    now: u64,
) -> Result<RecipeAnswered, Refusal> {
    let at = u
        .recipes
        .iter()
        .position(|r| r.id == id && r.status == RecipeStatus::Proposed)
        .ok_or(Refusal::NotFound)?;
    let before = to_json(&u.recipes[at]);
    if !allow {
        let recipe = &mut u.recipes[at];
        recipe.status = RecipeStatus::Declined;
        recipe.declined_ms = now;
        let line = declined_line(&recipe.learned_from);
        return Ok(RecipeAnswered {
            change: Change {
                target: id.to_string(),
                before,
                after: to_json(&u.recipes[at]),
                line,
            },
        });
    }
    let stage = u.recipes[at].stage;
    let replaced: Vec<String> = u
        .recipes
        .iter()
        .filter(|r| r.stage == stage && r.status == RecipeStatus::Approved)
        .map(|r| r.entry.clone())
        .collect();
    u.recipes
        .retain(|r| !(r.stage == stage && r.status == RecipeStatus::Approved));
    u.entries
        .retain(|e| !replaced.iter().any(|id| !id.is_empty() && *id == e.id));
    let at = u
        .recipes
        .iter()
        .position(|r| r.id == id)
        .ok_or(Refusal::NotFound)?;
    let text = u.recipes[at].process_text();
    let entry = parse_slot("release.process").and_then(|slot| {
        u.add(
            EntryDraft {
                slot,
                text: clip(&text, super::MAX_ENTRY_CHARS),
                absent: false,
                cites: Vec::new(),
                part: None,
            },
            Origin::DeveloperClick,
            now,
        )
        .ok()
    });
    let recipe = &mut u.recipes[at];
    recipe.status = RecipeStatus::Approved;
    recipe.approved_ms = now;
    recipe.entry = entry.unwrap_or_default();
    let line = format!(
        "I will check the next release against the steps from {}.",
        recipe.learned_from
    );
    Ok(RecipeAnswered {
        change: Change {
            target: id.to_string(),
            before,
            after: to_json(&u.recipes[at]),
            line,
        },
    })
}

fn declined_line(tag: &str) -> String {
    format!("I will not check releases against the steps from {tag}.")
}

/// Stop asking about or checking against the recipe `id` (a take-back: a
/// chat turn may do it, never the opposite). `NotFound` for an unknown,
/// declined or replaced id.
pub fn decline(u: &mut Understanding, id: &str, now: u64) -> Result<Change, Refusal> {
    let recipe = u
        .recipes
        .iter_mut()
        .find(|r| r.id == id && r.live())
        .ok_or(Refusal::NotFound)?;
    let before = to_json(recipe);
    recipe.status = RecipeStatus::Declined;
    recipe.declined_ms = now;
    Ok(Change {
        target: id.to_string(),
        before,
        after: to_json(recipe),
        line: declined_line(&recipe.learned_from),
    })
}

/// Undo a [`decline`]: while the recipe still equals `after`, put `before`
/// back. An approval comes back only as the owner's own earlier click left
/// it (`approved_ms` included); a recipe that was only proposed comes back
/// proposed. `WrongState` once the recipe moved on, `Invalid` for a pair
/// that is not a decline.
pub fn restore(u: &mut Understanding, before: &Recipe, after: &Recipe) -> Result<Change, Refusal> {
    let is_decline = before.id == after.id
        && before.live()
        && after.status == RecipeStatus::Declined
        && before.steps == after.steps
        && before.learned_from == after.learned_from
        && before.approved_ms == after.approved_ms
        && (before.status == RecipeStatus::Approved) == (before.approved_ms > 0);
    if !is_decline {
        return Err(Refusal::Invalid);
    }
    let recipe = u
        .recipes
        .iter_mut()
        .find(|r| r.id == after.id)
        .ok_or(Refusal::WrongState)?;
    if recipe != after {
        return Err(Refusal::WrongState);
    }
    *recipe = before.clone();
    let line = if before.status == RecipeStatus::Approved {
        format!(
            "I will check releases against the steps from {} again.",
            before.learned_from
        )
    } else {
        format!(
            "The question about the steps from {} is open again.",
            before.learned_from
        )
    };
    Ok(Change {
        target: after.id.clone(),
        before: to_json(after),
        after: to_json(before),
        line,
    })
}

fn to_json(recipe: &Recipe) -> Option<Value> {
    serde_json::to_value(recipe).ok()
}

// ---- Followed --------------------------------------------------------------

/// How a release went against a recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Follow {
    /// The first `done` steps held; the next one has time left.
    Holding { done: usize },
    /// Every step held, each with its time.
    Held,
    /// Step `step` failed or did not happen in its window; `line` is the
    /// one tell.
    Broke { step: usize, line: String },
}

enum Seen {
    Held(u64),
    Failed(String),
    Pending,
}

fn seen(step: &RecipeStep, obs: &ReleaseObservation, start: u64) -> Seen {
    match &step.kind {
        StepKind::Tagged => Seen::Held(start),
        StepKind::WorkflowPassed { workflow } => {
            let newest = obs.newest_runs();
            let Some(run) = newest.iter().find(|r| r.workflow == *workflow) else {
                return Seen::Pending;
            };
            match (run.status.as_str(), run.conclusion.as_str()) {
                ("completed", "success") if run.updated_ms > 0 => Seen::Held(run.updated_ms),
                ("completed", _) => Seen::Failed(format!("{workflow} did not pass")),
                _ => Seen::Pending,
            }
        }
        StepKind::Published { assets } => match obs.published() {
            Some(r) if r.assets >= *assets => Seen::Held(r.published_ms),
            Some(r) => Seen::Failed(format!(
                "the release was published with {}, not {assets}",
                assets_word(r.assets)
            )),
            None => Seen::Pending,
        },
        StepKind::Other => Seen::Pending,
    }
}

fn late(step: &RecipeStep) -> String {
    let within = span(step.within_ms);
    match &step.kind {
        StepKind::WorkflowPassed { workflow } => format!("{workflow} did not pass within {within}"),
        StepKind::Published { .. } => format!("the release was not published within {within}"),
        StepKind::Tagged | StepKind::Other => format!("a step did not happen within {within}"),
    }
}

fn last_time(step: &RecipeStep) -> String {
    let took = span(step.took_ms);
    match &step.kind {
        StepKind::WorkflowPassed { .. } => format!("it passed in {took}"),
        StepKind::Published { assets } => {
            format!(
                "it was published with {}, {took} after the tag",
                assets_word(*assets)
            )
        }
        StepKind::Tagged | StepKind::Other => step.evidence.clone(),
    }
}

/// Check `recipe`'s steps in order against what is observed for its tag.
/// Pure. A step that failed, or did not happen within its window after the
/// start, breaks it; one still in its window holds the check there. Held
/// only with a dated observation for every step.
#[must_use]
pub fn follow(recipe: &Recipe, obs: &ReleaseObservation, now: u64) -> Follow {
    let start = obs.start_ms();
    if start == 0 {
        return Follow::Holding { done: 0 };
    }
    for (i, step) in recipe.steps.iter().enumerate() {
        let deadline = start.saturating_add(step.within_ms);
        let broke = |what: String| Follow::Broke {
            step: i,
            line: format!(
                "{}: {what}. Last time ({}) {}.",
                clean_label(&obs.tag),
                step.revision,
                last_time(step)
            ),
        };
        match seen(step, obs, start) {
            Seen::Held(at) if at > 0 && (step.kind == StepKind::Tagged || at <= deadline) => {}
            Seen::Held(_) => return broke(late(step)),
            Seen::Failed(what) => return broke(what),
            Seen::Pending if now > deadline && step.kind != StepKind::Other => {
                return broke(late(step));
            }
            Seen::Pending => return Follow::Holding { done: i },
        }
    }
    Follow::Held
}

/// After every step held on `obs`: the steps' revision, time and how long
/// they took now come from this release (their windows stay).
pub fn held(u: &mut Understanding, id: &str, obs: &ReleaseObservation) {
    let start = obs.start_ms();
    let tag = clean_label(&obs.tag);
    let Some(recipe) = u.recipes.iter_mut().find(|r| r.id == id) else {
        return;
    };
    for step in &mut recipe.steps {
        if let Seen::Held(at) = seen(step, obs, start) {
            step.revision.clone_from(&tag);
            step.held_ms = at;
            step.took_ms = at.saturating_sub(start);
        }
    }
}

/// The subject of the duty that follows `tag` against recipe `id`.
#[must_use]
pub fn subject(id: &str, tag: &str) -> String {
    format!("recipe:{id}:{tag}")
}

/// The duty that follows a release against an approved recipe: code only,
/// no model step, and it may not spend at all (`run_cap` and
/// `cost_cap_micros` 0).
#[must_use]
pub fn new_duty(recipe: &Recipe, tag: &str, now: u64) -> NewDuty {
    let tag = clean_label(tag);
    NewDuty {
        kind: DutyKind::Recipe,
        subject: subject(&recipe.id, &tag),
        title: format!(
            "Release {tag}, checked against the steps from {}",
            recipe.learned_from
        ),
        state: DutyState::Waiting,
        next_actor: Actor::Outside,
        step: STEP_FOLLOW.to_string(),
        evidence: vec![Evidence {
            source: EvidenceSource::Code,
            at_ms: now,
            text: format!("{tag} seen"),
            ..Evidence::default()
        }],
        origin: Origin::DeveloperClick,
        detail: serde_json::json!({ "recipe": recipe.id, "tag": tag }),
        observed_at_ms: now,
        cost_cap_micros: 0,
        run_cap: 0,
        ..NewDuty::default()
    }
}

/// The followed duty after `follow` said `how`; `None` when nothing
/// changed. Held closes it done with a dated line per step; Broke hands it
/// to the developer with the one tell as its result. Never done on a
/// timeout.
#[must_use]
pub fn step_duty(duty: &Duty, how: &Follow, obs: &ReleaseObservation, now: u64) -> Option<Duty> {
    if !duty.state.is_live() || duty.kind != DutyKind::Recipe {
        return None;
    }
    let mut next = duty.clone();
    next.observed_at_ms = now;
    match how {
        Follow::Holding { done } => {
            let step = format!("{STEP_FOLLOW}:{done}");
            if next.step == step {
                return None;
            }
            next.step = step;
            next.step_since_ms = now;
        }
        Follow::Held => {
            next.state = DutyState::Done;
            next.next_actor = Actor::Doppel;
            next.result = Some(format!(
                "{} was released the usual way.",
                clean_label(&obs.tag)
            ));
            next.evidence.push(Evidence {
                source: EvidenceSource::Ci,
                at_ms: now,
                text: "every step held".to_string(),
                ..Evidence::default()
            });
            next.closed_at_ms = Some(now);
        }
        Follow::Broke { line, .. } => {
            if next.state == DutyState::Blocked && next.result.as_deref() == Some(line) {
                return None;
            }
            next.state = DutyState::Blocked;
            next.next_actor = Actor::Developer;
            next.actor_since_ms = now;
            next.result = Some(line.clone());
            next.evidence.push(Evidence {
                source: EvidenceSource::Ci,
                at_ms: now,
                text: line.clone(),
                ..Evidence::default()
            });
        }
    }
    Some(next)
}

/// What the recipes want read this beat: the tag of a release to follow
/// or to learn from, or `None`. `newest_tag` is the newest published
/// release the inventory saw; `following` the tag of a live recipe duty.
#[must_use]
pub fn tag_to_read(
    u: &Understanding,
    newest_tag: &str,
    following: Option<&str>,
    now: u64,
) -> Option<String> {
    if now < u.recipe_read_ms.saturating_add(RECIPE_POLL_MS) {
        return None;
    }
    if let Some(tag) = following {
        return Some(tag.to_string());
    }
    let tag = newest_tag.trim();
    if tag.is_empty() || tag == u.recipe_tag {
        return None;
    }
    let follows = u
        .recipes
        .iter()
        .any(|r| r.status == RecipeStatus::Approved && r.followable() && r.fits(tag));
    let may_propose = u.ready()
        && !u.recipes.iter().any(|r| {
            r.status == RecipeStatus::Proposed
                || (r.status == RecipeStatus::Declined
                    && now.saturating_sub(r.declined_ms) < DECLINED_BLOCKS_MS)
        });
    (follows || may_propose).then(|| tag.to_string())
}

#[cfg(test)]
mod tests;
