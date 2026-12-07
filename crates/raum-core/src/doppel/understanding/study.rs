//! What a study pass may write into the project model (plan 25 §3.7,
//! review 3 F1). Pure: the service runs the passes, these functions decide.
//!
//! A study is one files pass over all the material it covers (one follow-up
//! only for files the size caps left out) and one chats pass. Each answers
//! the checklist of [`SLOTS`](super::SLOTS).
//!
//! - [`apply_study_ops`]: a pass's `entry`, `absent`, `unknown` (files only)
//!   and `forget u…` ops, every cite checked against what the pass was
//!   shown; `know` (chats only, recent work) and fact `forget` go to
//!   [`Ledger::apply_ops`]. What code refuses is said in
//!   [`StudyReport::reasons`], for the follow-up pass or the log.
//! - [`Understanding::freshen`]: the daily check by code: which stages'
//!   material changed (those are studied again), and which entries only old
//!   chats say. After a files pass, `reverify` checks the cites into files
//!   that changed against what the pass was shown (review 3 F2).
//! - [`Ledger::retire_model_topics`]: at the overview, the facts the model
//!   now holds leave the knowledge (the developer's become entries).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;

use super::survey::{Material, RawCite, Shown, Survey, parse_cite, verify, verify_value};
use super::{
    CHAT_ONLY_KEPT_MS, Cite, Entry, EntryDraft, FRESHNESS_EVERY_MS, LifeStage, Part, ScopeFrom,
    ScopeValue, Slot, Understanding, find_provider, parse_slot, scope_value_ok,
};
use crate::doppel::hydrate::HydrationPhase;
use crate::doppel::knowledge::{HISTORY_TOPICS, is_model_topic};
use crate::doppel::ledger::{ApplyReport, LedgerLimits};
use crate::doppel::model::{DoppelOp, DoppelOps, Ledger, Refusal};
use crate::doppel::origin::Origin;
use crate::doppel::situation::clip;

/// Reasons for refused entries handed to the follow-up pass.
pub const MAX_REASONS: usize = 12;
/// The longest reason.
const MAX_REASON_CHARS: usize = 240;

/// What one pass covers: its kind, the stages whose questions it answers
/// (and whose material a files pass is shown), and whether it is the
/// follow-up over files the first files pass had no room for.
#[derive(Debug, Clone, Copy)]
pub struct PassScope<'a> {
    pub phase: HydrationPhase,
    pub stages: &'a [LifeStage],
    pub follow_up: bool,
}

/// Entries one pass may write.
pub fn pass_max_entries(phase: HydrationPhase) -> usize {
    match phase {
        HydrationPhase::Files => 40,
        HydrationPhase::Chats => 12,
    }
}

/// What a files pass is shown: the material, and for the follow-up what
/// code could not accept from the first pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilesPass {
    /// The stages whose questions it answers.
    pub stages: Vec<LifeStage>,
    pub material: Vec<Material>,
    /// [`StudyReport::reasons`] of the first pass.
    pub refused: Vec<String>,
    pub follow_up: bool,
}

impl FilesPass {
    /// The first files pass: all the material of `stages`, in stage order.
    pub fn first(survey: &Survey, stages: &BTreeSet<LifeStage>) -> Self {
        let mut material: Vec<Material> = Vec::new();
        for stage in stages {
            for m in survey.material.get(stage).into_iter().flatten() {
                if !material.iter().any(|o| o.path == m.path) {
                    material.push(m.clone());
                }
            }
        }
        Self {
            stages: stages.iter().copied().collect(),
            material,
            ..Self::default()
        }
    }

    /// The one follow-up: what of this pass's material was not shown
    /// (`shown`: the paths it was), with the reasons the first pass's
    /// entries were refused. `None` when everything was shown.
    pub fn follow_up(&self, shown: &BTreeSet<String>, refused: &[String]) -> Option<Self> {
        let material: Vec<Material> = self
            .material
            .iter()
            .filter(|m| !shown.contains(&m.path))
            .cloned()
            .collect();
        (!self.follow_up && !material.is_empty()).then(|| Self {
            stages: self.stages.clone(),
            material,
            refused: refused.iter().take(MAX_REASONS).cloned().collect(),
            follow_up: true,
        })
    }
}

/// What a pass did to the model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StudyReport {
    /// Entries written or confirmed, by id.
    pub entries: Vec<String>,
    /// Questions noted as not answered by the material.
    pub unknown: Vec<String>,
    /// Ops refused: the question (or op) and why.
    pub refused: Vec<(String, Refusal)>,
    /// Each refused entry in a sentence, for the follow-up pass or the log.
    pub reasons: Vec<String>,
    /// Entries taken out.
    pub forgotten: Vec<String>,
    /// Entries that went because none of their cites checked out again in
    /// the files that changed.
    pub dropped: Vec<String>,
    /// What the `know` and fact `forget` ops did.
    pub facts: ApplyReport,
}

impl StudyReport {
    pub fn changed(&self) -> bool {
        !self.entries.is_empty()
            || !self.unknown.is_empty()
            || !self.forgotten.is_empty()
            || !self.dropped.is_empty()
            || self.facts.changed()
    }

    fn refuse(&mut self, kind: &str, e: Refusal, reason: String) {
        self.refused.push((kind.to_string(), e));
        self.reasons.push(clip(&reason, MAX_REASON_CHARS));
    }
}

/// `key=value path:line`.
static SOURCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?P<key>[A-Za-z_]{1,32})\s*=\s*(?P<value>\S{1,80})\s+`?(?P<path>[^\s:`]+)`?:(?P<line>\d{1,7})\s*$")
        .expect("source pattern")
});

/// Apply one pass's ops (plan 25 §3.7, review 3 F1). `entry` and `absent`
/// for any question, with at least one cite that checks out against `shown`
/// and, for a part, its name on a cited line; `unknown` on a files pass for
/// the questions of its stages, its cites optional; `forget` of an entry
/// (`u…`) as `origin` may; `know` only on the chats pass and only about
/// recent work; fact `forget` as [`Ledger::apply_ops`] has it. Everything
/// else, `probe` included, is refused. A files pass that answers a question
/// takes back what an earlier pass said is unknown about it; a chat cannot.
pub fn apply_study_ops(
    ledger: &mut Ledger,
    ops: &DoppelOps,
    shown: &Shown,
    scope: PassScope<'_>,
    origin: Origin,
    now: u64,
) -> StudyReport {
    let files = scope.phase == HydrationPhase::Files;
    let mut report = StudyReport::default();
    let mut facts = DoppelOps::default();
    let mut written = 0;
    let mut answered: Vec<&'static Slot> = Vec::new();
    for op in &ops.ops {
        let name = op.op.trim().to_ascii_lowercase();
        let kind = op
            .kind
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        match name.as_str() {
            "entry" | "absent" | "unknown" => {
                let Some(slot) = parse_slot(&kind) else {
                    let why = format!("`{kind}` is not a question on the list.");
                    report.refuse(&kind, Refusal::Invalid, why);
                    continue;
                };
                if name == "unknown" {
                    if !files || !scope.stages.contains(&slot.stage) {
                        report.refused.push((kind, Refusal::NotHere));
                        continue;
                    }
                    let cites = checked_cites(op, shown);
                    let note = op.note.as_deref().unwrap_or_default();
                    match ledger.understanding.note_unknown(slot, note, cites, now) {
                        Ok(()) => report.unknown.push(kind),
                        Err(e) => report.refused.push((kind, e)),
                    }
                    continue;
                }
                if written >= pass_max_entries(scope.phase) {
                    report.refused.push((kind, Refusal::Full));
                    continue;
                }
                let added = study_draft(op, slot, name == "absent", shown).and_then(|d| {
                    ledger
                        .understanding
                        .add(d, origin, now)
                        .map_err(|e| (e, add_reason(op, slot, e)))
                });
                match added {
                    Ok(id) => {
                        written += 1;
                        report.entries.push(id);
                        answered.push(slot);
                    }
                    Err((e, why)) => report.refuse(&kind, e, why),
                }
            }
            "forget"
                if op
                    .id
                    .as_deref()
                    .is_some_and(|id| id.trim().starts_with('u')) =>
            {
                let id = op.id.as_deref().unwrap_or_default().trim();
                match ledger.understanding.forget_entry(id, origin) {
                    Ok(_) => report.forgotten.push(id.to_string()),
                    Err(e) => report.refused.push((name, e)),
                }
            }
            "forget" => facts.ops.push(op.clone()),
            "know"
                if scope.phase == HydrationPhase::Chats
                    && HISTORY_TOPICS.contains(&kind.as_str())
                    && !is_model_topic(&kind) =>
            {
                facts.ops.push(op.clone());
            }
            _ => report.refused.push((name, Refusal::NotHere)),
        }
    }
    if files {
        for slot in answered {
            if !report.unknown.contains(&slot.kind()) {
                ledger.understanding.answered(slot);
            }
        }
    }
    if !facts.ops.is_empty() {
        report.facts = ledger.apply_ops(&facts, LedgerLimits::default(), now);
    }
    report
}

/// The cites of `op` that check out against what the pass was shown.
fn checked_cites(op: &DoppelOp, shown: &Shown) -> Vec<Cite> {
    op.evidence
        .iter()
        .flatten()
        .filter_map(|e| parse_cite(e))
        .filter_map(|c| verify(&c, shown))
        .collect()
}

/// "`deploy.targets` "Runs on Fly.io"": an op, for a reason.
fn what(op: &DoppelOp, slot: &Slot) -> String {
    let note = op.note.as_deref().unwrap_or_default().trim();
    format!("`{}` \"{}\"", slot.kind(), clip(note, 80))
}

/// Why code refused to add a draft that was checked already.
fn add_reason(op: &DoppelOp, slot: &Slot, e: Refusal) -> String {
    let what = what(op, slot);
    match e {
        Refusal::Empty => format!("{what}: the note was empty."),
        Refusal::TurnedDown => {
            format!(
                "{what}: the developer said what is true there; never contradict or restate it."
            )
        }
        Refusal::Full => format!("{what}: there is no room left for it."),
        _ => format!("{what}: raum could not take it."),
    }
}

/// One `entry` or `absent` op as a draft, its cites checked. A part's name
/// must be written on a cited file line (one line either way) unless only
/// chats cite it; a scope value counts only where its own cite shows it.
fn study_draft(
    op: &DoppelOp,
    slot: &'static Slot,
    absent: bool,
    shown: &Shown,
) -> Result<EntryDraft, (Refusal, String)> {
    let cites = checked_cites(op, shown);
    if cites.is_empty() {
        let given = op.evidence.iter().flatten().next().map_or_else(
            || "none was given".to_string(),
            |e| format!("{} is not on a line you were shown", clip(e.trim(), 80)),
        );
        return Err((
            Refusal::NoEvidence,
            format!(
                "{}: no evidence checked out ({given}). Copy a few words exactly from the line \
                 you cite.",
                what(op, slot)
            ),
        ));
    }
    let part = match op.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) if slot.part && !absent => Some(study_part(title, op, slot, &cites, shown)?),
        _ => None,
    };
    Ok(EntryDraft {
        slot,
        text: op.note.clone().unwrap_or_default(),
        absent,
        cites,
        part,
    })
}

fn study_part(
    title: &str,
    op: &DoppelOp,
    slot: &Slot,
    cites: &[Cite],
    shown: &Shown,
) -> Result<Part, (Refusal, String)> {
    let what = || format!("`{}` `{}`", slot.kind(), clip(title, 80));
    let Some((provider, name)) = title.split_once(':') else {
        return Err((
            Refusal::Invalid,
            format!("{}: a title is `provider:name`.", what()),
        ));
    };
    let (provider, name) = (provider.trim(), name.trim());
    if !find_provider(&provider.to_ascii_lowercase()).is_some_and(|p| p.fits(slot)) {
        return Err((
            Refusal::Invalid,
            format!(
                "{}: {provider} is not a provider on the list for this question; say it in the \
                 note and leave `title` null.",
                what()
            ),
        ));
    }
    if !scope_value_ok(name) {
        return Err((
            Refusal::Invalid,
            format!("{}: the name has characters raum does not accept.", what()),
        ));
    }
    let files: Vec<(&str, u32)> = cites
        .iter()
        .filter_map(|c| match c {
            Cite::File { path, line, .. } => Some((path.as_str(), *line)),
            _ => None,
        })
        .collect();
    if !files.is_empty()
        && !files
            .iter()
            .any(|(path, line)| verify_value(name, path, *line, shown).is_some())
    {
        return Err((
            Refusal::NoEvidence,
            format!(
                "{}: the name {name} is on none of the cited lines. Cite the line that spells \
                 it out.",
                what()
            ),
        ));
    }
    let mut scope = BTreeMap::new();
    for source in op.sources.iter().flatten() {
        let Some(c) = SOURCE.captures(source) else {
            continue;
        };
        let (path, value) = (&c["path"], &c["value"]);
        let Some(line) = c["line"]
            .parse()
            .ok()
            .and_then(|line| verify_value(value, path, line, shown))
        else {
            continue;
        };
        scope.insert(
            c["key"].to_ascii_lowercase(),
            ScopeValue {
                value: value.to_string(),
                from: ScopeFrom::File {
                    path: path.to_string(),
                    line,
                },
            },
        );
    }
    Ok(Part {
        provider: provider.to_ascii_lowercase(),
        name: name.to_string(),
        scope,
        deployed: None,
    })
}

/// What the daily check found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Freshen {
    /// Stages to study again: their material changed.
    pub restudy: BTreeSet<LifeStage>,
    /// Entries that went: only chats said them, the newest older than
    /// [`CHAT_ONLY_KEPT_MS`].
    pub expired: Vec<String>,
}

impl Understanding {
    /// A study begins: what code read without a model goes in at once.
    pub fn begin_study(&mut self, survey: &Survey, now: u64) {
        for draft in &survey.code_entries {
            // A question already full of the developer's entries keeps them.
            let _ = self.add(draft.clone(), Origin::ObservedByCode, now);
        }
    }

    /// The daily check is due: the model was studied, and the last check is
    /// [`FRESHNESS_EVERY_MS`] old.
    pub fn freshness_due(&self, now: u64) -> bool {
        !self.material.is_empty() && now.saturating_sub(self.fresh_at_ms) >= FRESHNESS_EVERY_MS
    }

    /// A pass was shown the material of `stages`: remember its digests,
    /// what the daily check compares against.
    pub fn record_material(&mut self, survey: &Survey, stages: &[LifeStage]) {
        for stage in stages {
            let digest = survey.digests.get(stage).cloned().unwrap_or_default();
            self.material.insert(stage.key().to_string(), digest);
        }
    }

    /// The daily check (review 3 F2), code only. The stages whose material
    /// changed since a files pass read it are to be studied again; that
    /// pass checks the cites into what changed (`reverify`). An entry that
    /// only chats say, the newest older than [`CHAT_ONLY_KEPT_MS`], goes.
    /// `survey` is `None` where there is nothing to compare (outside git).
    /// Never touches the developer's entries.
    pub fn freshen(&mut self, survey: Option<&Survey>, now: u64) -> Freshen {
        let mut out = Freshen::default();
        self.entries.retain(|e| {
            let keep = e.origin.is_developers() || !said_only_in_old_chats(e, now);
            if !keep {
                out.expired.push(e.id.clone());
            }
            keep
        });
        if let Some(survey) = survey.filter(|_| !self.material.is_empty()) {
            for stage in LifeStage::ALL {
                let now_digest = survey.digests.get(&stage).map_or("", String::as_str);
                let then = self.material.get(stage.key()).map_or("", String::as_str);
                if now_digest != then {
                    out.restudy.insert(stage);
                }
            }
        }
        self.fresh_at_ms = now;
        out
    }

    /// After a files pass (review 3 F2): each file cite of an entry code or
    /// a model wrote is checked again where its file changed since. A cite
    /// into a file that is gone goes; one into a file this pass was shown
    /// must still find its quote there ([`verify`]), else it goes. A cite
    /// into a changed file the pass was not shown waits for a pass that is.
    /// An entry with no cite left goes: the pass did not write it again.
    /// Returns the ids of the entries that went.
    fn reverify(&mut self, shown: &Shown, survey: &Survey) -> Vec<String> {
        let mut gone = Vec::new();
        self.entries.retain_mut(|entry| {
            if entry.origin.is_developers() {
                return true;
            }
            let mut kept: Vec<Cite> = Vec::with_capacity(entry.cites.len());
            for cite in std::mem::take(&mut entry.cites) {
                let checked = match &cite {
                    Cite::File {
                        path,
                        line,
                        quote,
                        blob,
                    } => match shown.blobs.get(path).or_else(|| survey.blobs.get(path)) {
                        None => None,
                        Some(now)
                            if now == blob
                                || blob.is_empty()
                                || !shown.files.contains_key(path) =>
                        {
                            Some(cite)
                        }
                        Some(_) => verify(
                            &RawCite::File {
                                path: path.clone(),
                                line: *line,
                                quote: quote.clone(),
                            },
                            shown,
                        ),
                    },
                    _ => Some(cite),
                };
                if let Some(c) = checked.filter(|c| !kept.contains(c)) {
                    kept.push(c);
                }
            }
            entry.cites = kept;
            if entry.cites.is_empty() {
                gone.push(entry.id.clone());
                return false;
            }
            true
        });
        gone
    }
}

/// Only chats say it, and the newest of them is older than
/// [`CHAT_ONLY_KEPT_MS`].
fn said_only_in_old_chats(e: &Entry, now: u64) -> bool {
    let mut chats = e.cites.iter().map(|c| match c {
        Cite::Chat { at_ms, .. } => Some(*at_ms),
        _ => None,
    });
    let newest = chats.clone().flatten().max();
    chats.all(|c| c.is_some())
        && newest.is_some_and(|at| now.saturating_sub(at) > CHAT_ONLY_KEPT_MS)
}

/// The slot a fact of a model topic belongs in, for the developer's own
/// facts when the model takes those topics over.
fn slot_of_topic(topic: &str) -> Option<&'static Slot> {
    parse_slot(match topic {
        "purpose" => "product.what",
        "stack" => "stack.languages",
        "convention" => "workflow.conventions",
        "command" => "build.build",
        "deploy" | "service" => "deploy.targets",
        "url" | "environment" => "deploy.environments",
        "variable" => "security.secrets",
        _ => return None,
    })
}

impl Ledger {
    /// Fold one study pass's answer in (plan 25 §3.7): its ops as
    /// [`apply_study_ops`] takes them, then on a files pass the cites into
    /// files that changed are checked again (`reverify`), and the
    /// material of the pass's stages is remembered as seen. The first files
    /// pass answers the checklist of its stages again, so what was unknown
    /// about them before is forgotten first.
    pub fn fold_study_pass(
        &mut self,
        scope: PassScope<'_>,
        ops: &DoppelOps,
        shown: &Shown,
        survey: &Survey,
        now: u64,
    ) -> StudyReport {
        if scope.phase == HydrationPhase::Files && !scope.follow_up {
            self.understanding
                .unknown
                .retain(|u| !scope.stages.contains(&u.stage));
        }
        let mut report = apply_study_ops(self, ops, shown, scope, Origin::ModelFromProject, now);
        if !shown.files.is_empty() {
            report.dropped = self.understanding.reverify(shown, survey);
            self.understanding.record_material(survey, scope.stages);
        }
        report
    }

    /// When the overview is shown (plan 25 §3.7, "Legacy facts"): facts a
    /// model wrote about what the project is and how it runs are removed,
    /// the model holds them now; the developer's own become entries, their
    /// origin kept, read as "you added it". Recent work and state stay.
    /// Returns how many facts left the knowledge.
    pub fn retire_model_topics(&mut self, now: u64) -> usize {
        let before = self.knowledge.facts.len();
        let facts = std::mem::take(&mut self.knowledge.facts);
        for fact in facts {
            if !is_model_topic(&fact.topic) {
                self.knowledge.facts.push(fact);
                continue;
            }
            if !fact.origin.is_developers() {
                continue;
            }
            let noted = slot_of_topic(&fact.topic).is_some_and(|slot| {
                self.understanding
                    .add(
                        EntryDraft {
                            slot,
                            text: fact.text.clone(),
                            absent: false,
                            cites: vec![Cite::Message { seq: 0 }],
                            part: None,
                        },
                        fact.origin,
                        now,
                    )
                    .is_ok()
            });
            if !noted {
                self.knowledge.facts.push(fact);
            }
        }
        before - self.knowledge.facts.len()
    }
}

#[cfg(test)]
mod tests;
