//! What a study pass may write into the project model, and when the study
//! is done (plan 25 §3.7, §3.8). Pure: the service runs the passes, these
//! functions decide.
//!
//! - [`apply_study_ops`]: a pass's `entry`, `absent` and `forget u…` ops,
//!   every cite checked against what the pass was shown; `know` (chats only,
//!   recent work) and fact `forget` go to [`Ledger::apply_ops`].
//! - [`next_gap_pass`]: the slots still unclear that new or unseen material
//!   could fill; `None` is converged.
//! - [`Understanding::freshen`]: the daily check by code that moves cites
//!   whose lines moved, marks stale what changed and says which stages to
//!   study again.
//! - [`Ledger::retire_model_topics`]: at the overview, the facts the model
//!   now holds leave the knowledge (the developer's become entries).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;

use super::survey::{Material, Shown, Survey, parse_cite, verify, verify_value};
use super::{
    CHAT_CITE_STALE_MS, Cite, EntryDraft, FRESHNESS_EVERY_MS, Gap, Hints, LifeStage,
    MAX_GAP_PASSES, MAX_TRIES_PER_SLOT, Part, ScopeFrom, ScopeValue, SeenHints, Slot,
    Understanding, parse_slot,
};
use crate::doppel::hydrate::HydrationPhase;
use crate::doppel::knowledge::{HISTORY_TOPICS, is_model_topic};
use crate::doppel::ledger::{ApplyReport, LedgerLimits};
use crate::doppel::model::{DoppelOp, DoppelOps, Ledger, Refusal};
use crate::doppel::origin::Origin;

/// A gap pass's prompt, all of it.
pub const GAP_PROMPT_CHARS: usize = 32_000;
/// Gaps one gap pass looks at.
pub const MAX_GAPS_PER_PASS: usize = 4;
/// How far a quote may have moved in a changed file and still count.
pub const QUOTE_MOVE_LINES: u32 = 20;

/// What code knows beside the model when it judges a slot: the survey's
/// markers and what it left unread, and whether a deployment was seen.
pub fn hints_from(survey: &Survey, ledger: &Ledger) -> Hints {
    Hints {
        markers: survey.markers.clone(),
        unread: survey.unread.clone(),
        deployments_seen: deployments_seen(ledger),
    }
}

/// The same from what the last survey left in the model
/// ([`Understanding::seen`]), for a look, the settings view and the beat,
/// which have no survey at hand.
pub fn kept_hints(ledger: &Ledger) -> Hints {
    ledger.understanding.seen.hints(deployments_seen(ledger))
}

/// The situation saw a deployment of this project.
fn deployments_seen(ledger: &Ledger) -> bool {
    ledger
        .situation
        .commitments
        .iter()
        .any(crate::doppel::situation::Commitment::observed_service)
}

/// The stages whose material a files pass is shown (the chats pass and a
/// gap pass: any). What it may write is not bound to them: any slot, as long
/// as a cite checks out.
pub fn pass_stages(phase: HydrationPhase) -> &'static [LifeStage] {
    use LifeStage as L;
    match phase {
        HydrationPhase::Docs => &[L::Product, L::Stack, L::Build, L::Workflow, L::Release],
        HydrationPhase::Infra => &[L::Deploy, L::Observe, L::Dependencies, L::Security],
        HydrationPhase::Chats | HydrationPhase::Gaps => &LifeStage::ALL,
    }
}

/// Entries one pass may write.
pub fn pass_max_entries(phase: HydrationPhase) -> usize {
    match phase {
        HydrationPhase::Docs | HydrationPhase::Infra => 14,
        HydrationPhase::Chats | HydrationPhase::Gaps => 8,
    }
}

/// What a pass did to the model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StudyReport {
    /// Entries written or confirmed, by id.
    pub entries: Vec<String>,
    /// Ops refused: the slot (or op) and why.
    pub refused: Vec<(String, Refusal)>,
    /// Entries taken out.
    pub forgotten: Vec<String>,
    /// Slots an entry was refused for: each counts as a try.
    pub tried: BTreeSet<String>,
    /// What the `know` and fact `forget` ops did.
    pub facts: ApplyReport,
}

impl StudyReport {
    pub fn changed(&self) -> bool {
        !self.entries.is_empty() || !self.forgotten.is_empty() || self.facts.changed()
    }
}

/// `key=value path:line`.
static SOURCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?P<key>[A-Za-z_]{1,32})\s*=\s*(?P<value>\S{1,80})\s+`?(?P<path>[^\s:`]+)`?:(?P<line>\d{1,7})\s*$")
        .expect("source pattern")
});

/// Apply one pass's ops (plan 25 §3.7). `entry` and `absent` for any slot,
/// with at least one cite that checks out against
/// `shown` and, for a part, its name on a cited line; `forget` of an entry
/// (`u…`) as `origin` may; `know` only on the chats pass and only about
/// recent work; fact `forget` as [`Ledger::apply_ops`] has it. Everything
/// else, `probe` included, is refused.
pub fn apply_study_ops(
    ledger: &mut Ledger,
    ops: &DoppelOps,
    shown: &Shown,
    phase: HydrationPhase,
    origin: Origin,
    now: u64,
) -> StudyReport {
    let stages = pass_stages(phase);
    let mut report = StudyReport::default();
    let mut facts = DoppelOps::default();
    let mut written = 0;
    for op in &ops.ops {
        let name = op.op.trim().to_ascii_lowercase();
        let kind = op
            .kind
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        match name.as_str() {
            "entry" | "absent" => {
                let Some(slot) = parse_slot(&kind) else {
                    report.refused.push((kind, Refusal::Invalid));
                    continue;
                };
                if written >= pass_max_entries(phase) {
                    report.refused.push((kind, Refusal::Full));
                    continue;
                }
                let added = study_draft(op, slot, name == "absent", shown)
                    .and_then(|d| ledger.understanding.add(d, origin, now));
                match added {
                    Ok(id) => {
                        written += 1;
                        report.entries.push(id);
                    }
                    Err(e) => {
                        // A try counts against the material of the slot's
                        // own stage, so only where that was shown.
                        if e == Refusal::NoEvidence && stages.contains(&slot.stage) {
                            report.tried.insert(slot.kind());
                        }
                        report.refused.push((kind, e));
                    }
                }
            }
            "forget"
                if op
                    .id
                    .as_deref()
                    .is_some_and(|id| id.trim().starts_with('u')) =>
            {
                let id = op.id.as_deref().unwrap_or_default().trim();
                match ledger.understanding.forget_entry(id, origin, now) {
                    Ok(_) => report.forgotten.push(id.to_string()),
                    Err(e) => report.refused.push((name, e)),
                }
            }
            "forget" => facts.ops.push(op.clone()),
            "know"
                if phase == HydrationPhase::Chats
                    && HISTORY_TOPICS.contains(&kind.as_str())
                    && !is_model_topic(&kind) =>
            {
                facts.ops.push(op.clone());
            }
            _ => report.refused.push((name, Refusal::NotHere)),
        }
    }
    if !facts.ops.is_empty() {
        report.facts = ledger.apply_ops(&facts, LedgerLimits::default(), now);
    }
    report
}

/// One `entry` or `absent` op as a draft, its cites checked. A part's name
/// must be written on a cited file line (one line either way) unless only
/// chats cite it; a scope value counts only where its own cite shows it.
fn study_draft(
    op: &DoppelOp,
    slot: &'static Slot,
    absent: bool,
    shown: &Shown,
) -> Result<EntryDraft, Refusal> {
    let cites: Vec<Cite> = op
        .evidence
        .iter()
        .flatten()
        .filter_map(|e| parse_cite(e))
        .filter_map(|c| verify(&c, shown))
        .collect();
    if cites.is_empty() {
        return Err(Refusal::NoEvidence);
    }
    let part = match op.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) if slot.part && !absent => Some(study_part(title, op, &cites, shown)?),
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

fn study_part(title: &str, op: &DoppelOp, cites: &[Cite], shown: &Shown) -> Result<Part, Refusal> {
    let (provider, name) = title.split_once(':').ok_or(Refusal::Invalid)?;
    let (provider, name) = (provider.trim(), name.trim());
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
        return Err(Refusal::NoEvidence);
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

/// One gap pass: the gaps it targets and the material picked for them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GapPass {
    pub gaps: Vec<Gap>,
    /// The stages it covers.
    pub stages: BTreeSet<LifeStage>,
    pub material: Vec<Material>,
}

/// The next gap pass (plan 25 §3.7), or `None`: converged. Up to
/// [`MAX_GAPS_PER_PASS`] gaps in stage order whose stage has material this
/// study has not shown yet, or whose slot was last tried on other material,
/// and which were tried fewer than [`MAX_TRIES_PER_SLOT`] times; never more
/// than [`MAX_GAP_PASSES`] in a study.
pub fn next_gap_pass(
    model: &Understanding,
    survey: &Survey,
    shown_so_far: &BTreeSet<String>,
    hints: &Hints,
) -> Option<GapPass> {
    if model.round.gap_passes >= MAX_GAP_PASSES {
        return None;
    }
    let mut gaps = Vec::new();
    for gap in model.gaps(hints) {
        let tries = model.tries.get(&gap.slot.kind());
        if tries.is_some_and(|t| t.passes >= MAX_TRIES_PER_SLOT) {
            continue;
        }
        let digest = survey.digests.get(&gap.stage).map_or("", String::as_str);
        let unseen = survey
            .material
            .get(&gap.stage)
            .is_some_and(|m| m.iter().any(|m| !shown_so_far.contains(&m.path)));
        let other = !digest.is_empty() && tries.map_or("", |t| t.material.as_str()) != digest;
        if unseen || other {
            gaps.push(gap);
        }
        if gaps.len() == MAX_GAPS_PER_PASS {
            break;
        }
    }
    if gaps.is_empty() {
        return None;
    }
    let stages: BTreeSet<LifeStage> = gaps.iter().map(|g| g.stage).collect();
    Some(GapPass {
        material: material_of(survey, &stages, shown_so_far),
        gaps,
        stages,
    })
}

/// A directed pass over `stages` (their material changed or an entry went
/// stale): every gap of theirs and all their material.
pub fn directed_pass(
    model: &Understanding,
    survey: &Survey,
    stages: &BTreeSet<LifeStage>,
    hints: &Hints,
) -> GapPass {
    GapPass {
        gaps: model
            .gaps(hints)
            .into_iter()
            .filter(|g| stages.contains(&g.stage))
            .collect(),
        material: material_of(survey, stages, &BTreeSet::new()),
        stages: stages.clone(),
    }
}

/// The stages' material, what this study has not shown first.
fn material_of(
    survey: &Survey,
    stages: &BTreeSet<LifeStage>,
    shown_so_far: &BTreeSet<String>,
) -> Vec<Material> {
    let mut out: Vec<Material> = Vec::new();
    for unseen_first in [true, false] {
        for stage in stages {
            for m in survey.material.get(stage).into_iter().flatten() {
                let unseen = !shown_so_far.contains(&m.path);
                if unseen == unseen_first && !out.iter().any(|o| o.path == m.path) {
                    out.push(m.clone());
                }
            }
        }
    }
    out
}

/// What the daily freshness check found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Freshen {
    /// Stages to study again: their material changed, or an entry went
    /// stale.
    pub restudy: BTreeSet<LifeStage>,
    /// Cites moved to where their quote is now.
    pub moved: usize,
    /// Entries that went stale.
    pub stale: Vec<String>,
    /// Entries removed because no cite was left.
    pub removed: Vec<String>,
}

impl Understanding {
    /// A study begins: what code read without a model goes in at once, and
    /// a full study starts its round of gap passes again.
    pub fn begin_study(&mut self, survey: &Survey, full: bool, now: u64) {
        self.seen = SeenHints::of(&survey.markers, &survey.unread);
        for draft in &survey.code_entries {
            // A slot already full of the developer's entries keeps them.
            let _ = self.add(draft.clone(), Origin::ObservedByCode, now);
        }
        if full {
            self.round.gap_passes = 0;
            self.round.converged_ms = 0;
        }
    }

    /// A gap pass is about to run: each slot it asks about counts a try on
    /// its stage's material, so it is not asked again about the same
    /// files. A directed pass takes its stages off the list to study
    /// again; any other counts toward the study's round.
    pub fn start_gap_pass(&mut self, pass: &GapPass, survey: &Survey, directed: bool) {
        for gap in &pass.gaps {
            let digest = survey.digests.get(&gap.stage).map_or("", String::as_str);
            self.note_try(&gap.slot.kind(), digest);
        }
        if directed {
            self.restudy.retain(|s| !pass.stages.contains(s));
        } else {
            self.round.gap_passes = self.round.gap_passes.saturating_add(1);
        }
    }

    /// The daily freshness check is due: the model was studied, and the
    /// last check is [`FRESHNESS_EVERY_MS`] old.
    pub fn freshness_due(&self, now: u64) -> bool {
        !self.material.is_empty() && now.saturating_sub(self.fresh_at_ms) >= FRESHNESS_EVERY_MS
    }

    /// The files whose cites the freshness check must read again: cited by
    /// a model entry, and their blob changed.
    pub fn cited_and_changed(&self, survey: &Survey) -> BTreeSet<String> {
        self.entries
            .iter()
            .filter(|e| !e.origin.is_developers())
            .flat_map(|e| &e.cites)
            .filter_map(|c| match c {
                Cite::File { path, blob, .. }
                    if survey.blobs.get(path).is_some_and(|now| now != blob) =>
                {
                    Some(path.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// No gap pass is left: the model is as complete as the material
    /// allows.
    pub fn converge(&mut self, now: u64) {
        self.round.converged_ms = now.max(1);
    }

    /// A directed pass looked at `slot` on the stage material `digest`.
    pub fn note_try(&mut self, slot: &str, digest: &str) {
        let tries = self.tries.entry(slot.to_string()).or_default();
        if tries.material != digest {
            tries.passes = 0;
            tries.material = digest.to_string();
        }
        tries.passes = tries.passes.saturating_add(1);
    }

    /// A pass was shown the material of `stages`: remember its digests,
    /// what the freshness check compares against.
    pub fn record_material(&mut self, survey: &Survey, stages: &[LifeStage]) {
        for stage in stages {
            let digest = survey.digests.get(stage).cloned().unwrap_or_default();
            self.material.insert(stage.key().to_string(), digest);
        }
    }

    /// The freshness check (plan 25 §3.8), code only. `lines_of` reads a
    /// file's current lines as the survey shows them (redacted, values
    /// blanked). Never touches the developer's entries.
    pub fn freshen(
        &mut self,
        survey: &Survey,
        lines_of: impl Fn(&str) -> Option<Vec<String>>,
        now: u64,
    ) -> Freshen {
        let mut out = Freshen::default();
        for entry in &mut self.entries {
            if entry.origin.is_developers() {
                continue;
            }
            let mut lost = false;
            let mut kept = Vec::with_capacity(entry.cites.len());
            for cite in std::mem::take(&mut entry.cites) {
                let Cite::File {
                    path,
                    line,
                    quote,
                    blob,
                } = cite
                else {
                    kept.push(cite);
                    continue;
                };
                // A file that is gone takes its cite with it.
                let Some(now_blob) = survey.blobs.get(&path) else {
                    continue;
                };
                if *now_blob == blob || blob.is_empty() {
                    kept.push(Cite::File {
                        path,
                        line,
                        quote,
                        blob: now_blob.clone(),
                    });
                    continue;
                }
                match lines_of(&path).and_then(|lines| find_quote(&lines, &quote, line)) {
                    Some(at) => {
                        out.moved += usize::from(at != line);
                        kept.push(Cite::File {
                            path,
                            line: at,
                            quote,
                            blob: now_blob.clone(),
                        });
                    }
                    None => {
                        lost = true;
                        kept.push(Cite::File {
                            path,
                            line,
                            quote,
                            blob,
                        });
                    }
                }
            }
            entry.cites = kept;
            let newest_chat = entry
                .cites
                .iter()
                .filter_map(|c| match c {
                    Cite::Chat { at_ms, .. } => Some(*at_ms),
                    _ => None,
                })
                .max();
            let chats_old = !entry.cites.iter().any(Cite::is_firm)
                && newest_chat.is_some_and(|at| now.saturating_sub(at) > CHAT_CITE_STALE_MS);
            if (lost || chats_old) && !entry.stale {
                entry.stale = true;
                out.stale.push(entry.id.clone());
                out.restudy.insert(entry.stage);
            }
        }
        let (gone, left): (Vec<_>, Vec<_>) = std::mem::take(&mut self.entries)
            .into_iter()
            .partition(|e| !e.origin.is_developers() && e.cites.is_empty());
        self.entries = left;
        for e in gone {
            out.restudy.insert(e.stage);
            out.removed.push(e.id);
        }
        if !self.material.is_empty() {
            for stage in LifeStage::ALL {
                let now_digest = survey.digests.get(&stage).map_or("", String::as_str);
                let then = self.material.get(stage.key()).map_or("", String::as_str);
                if now_digest != then {
                    out.restudy.insert(stage);
                }
            }
        }
        self.seen = SeenHints::of(&survey.markers, &survey.unread);
        self.fresh_at_ms = now;
        out
    }
}

/// The line within [`QUOTE_MOVE_LINES`] of `line` that holds `quote`
/// (whitespace-normalised), the nearest first.
fn find_quote(lines: &[String], quote: &str, line: u32) -> Option<u32> {
    let quote = quote.split_whitespace().collect::<Vec<_>>().join(" ");
    if quote.is_empty() {
        return None;
    }
    let from = line.saturating_sub(QUOTE_MOVE_LINES).max(1);
    let to = line.saturating_add(QUOTE_MOVE_LINES);
    (from..=to)
        .filter(|n| {
            lines.get(*n as usize - 1).is_some_and(|l| {
                l.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains(&quote)
            })
        })
        .min_by_key(|n| n.abs_diff(line))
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
    /// [`apply_study_ops`] takes them, a refused entry as a try for its
    /// slot, and the material of `stages` as seen when the pass was shown
    /// files.
    pub fn fold_study_pass(
        &mut self,
        phase: HydrationPhase,
        ops: &DoppelOps,
        shown: &Shown,
        survey: &Survey,
        stages: &[LifeStage],
        now: u64,
    ) -> StudyReport {
        let report = apply_study_ops(self, ops, shown, phase, Origin::ModelFromProject, now);
        for kind in &report.tried {
            if let Some(slot) = parse_slot(kind) {
                let digest = survey.digests.get(&slot.stage).map_or("", String::as_str);
                self.understanding.note_try(kind, digest);
            }
        }
        if !shown.files.is_empty() {
            self.understanding.record_material(survey, stages);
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
