//! What a look decides (plan 20 §3.5): every journal entry it is shown and
//! every card that landed is an input with an id (`j41`, `c_ab12cd`), and
//! the answer names one decision for each from a fixed list. The schema a
//! look runs with is built from its own ids ([`look_schema`]), code refuses
//! an answer that leaves one out or contradicts its ops
//! ([`check_dispositions`]), and code, not the model, fills what a card
//! comes from ([`fill_from_inputs`]). Who acts next and when an input is
//! looked at again follow from the decision through the existing machinery
//! (the card's lifecycle, the session's next turn, a duty); nothing new is
//! stored.

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::WATCH_IDEAS;
use super::model::{DoppelOp, DoppelOps, ItemStatus, JournalEntry, JournalKind, Ledger};
use super::prompt::{MAX_JOURNAL_ENTRIES, MAX_URGENT_JOURNAL_ENTRIES, ops_schema_for};

#[cfg(test)]
mod tests;

/// The ops a look may use. `escalate` is added per run, when it may hand a
/// card to a stronger agent ([`ESCALATE_OP`]). No `know`, `forget` or
/// `probe`: a study writes how the project works, and code builds checks.
pub const LOOK_OPS: &[&str] = &["add", "claim", "resolve", "reopen", "retire", "verify"];
/// Offered to a look that may ask for research or a fix.
pub const ESCALATE_OP: &str = "escalate";

/// What an input is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    /// A journal entry: a prompt, a finished or failed turn, a watch report.
    Journal,
    /// A card a session finished working on, waiting for its verdict.
    Landed,
}

/// One thing a look must decide about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookInput {
    /// `j41` for a journal entry, `c_ab12cd` for a landed card.
    pub id: String,
    pub kind: InputKind,
    /// Journal entries.
    pub seq: Option<u64>,
    /// Landed cards.
    pub item_id: Option<String>,
    /// Watch reports: the fact key (`ci:main`).
    pub fact_key: Option<String>,
    /// Watch reports: the watch that reported it.
    pub watch: Option<String>,
    /// The live duty that already follows this entry. Plan 60's
    /// `duty::work::followed_by` sets it; until then it is always `None`.
    pub followed_by: Option<String>,
    /// A finished agent turn: `verify` may report on it.
    pub finished_turn: bool,
    /// A finished turn an earlier look read but never judged
    /// (`Ledger::unjudged_turns`), rendered "(earlier, not judged yet)".
    pub unjudged: bool,
}

impl LookInput {
    fn journal(e: &JournalEntry, unjudged: bool) -> Self {
        let fact = e.kind == JournalKind::Fact;
        Self {
            id: format!("j{}", e.seq),
            kind: InputKind::Journal,
            seq: Some(e.seq),
            item_id: None,
            fact_key: e.key.clone().filter(|_| fact),
            watch: fact.then(|| e.session.clone()),
            followed_by: None,
            finished_turn: e.kind == JournalKind::Completed,
            unjudged,
        }
    }

    fn landed(item_id: &str) -> Self {
        Self {
            id: format!("c_{item_id}"),
            kind: InputKind::Landed,
            seq: None,
            item_id: Some(item_id.to_string()),
            fact_key: None,
            watch: None,
            followed_by: None,
            finished_turn: false,
            unjudged: false,
        }
    }

    /// Whether `id`, as a model wrote it, names this input: `j41`, `41` or
    /// `[j41]` for an entry; `c_ab12cd` or `ab12cd` for a card.
    #[must_use]
    pub fn named(&self, id: &str) -> bool {
        let id = bare(id);
        if id == self.id {
            return true;
        }
        match self.kind {
            InputKind::Journal => self.seq.is_some_and(|seq| id == seq.to_string()),
            InputKind::Landed => self.item_id.as_deref() == Some(id),
        }
    }
}

/// An id without the brackets and spaces a model may put around it.
fn bare(id: &str) -> &str {
    id.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim()
}

/// The decisions a look can make about an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Disposition {
    /// It shows something that should happen and nobody is handling: an
    /// `add` lists it in `inputs`.
    NewCard,
    /// A live card already covers it.
    OnCard,
    /// A session working now is doing it.
    Covered,
    /// doppel already follows it: a live duty, or the `verify` claims the
    /// answer makes about a finished turn.
    Followed,
    /// The entry itself shows the work finished.
    Done,
    /// Nothing follows from it.
    NoWork,
    /// A landed card whose work is done: `resolve` it.
    Verified,
    /// A landed card whose session finished without doing it: `reopen` it.
    NotDone,
    /// The inputs do not show either way: asked again next look.
    CannotTell,
}

impl Disposition {
    pub const ALL: [Self; 9] = [
        Self::NewCard,
        Self::OnCard,
        Self::Covered,
        Self::Followed,
        Self::Done,
        Self::NoWork,
        Self::Verified,
        Self::NotDone,
        Self::CannotTell,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NewCard => "new_card",
            Self::OnCard => "on_card",
            Self::Covered => "covered",
            Self::Followed => "followed",
            Self::Done => "done",
            Self::NoWork => "no_work",
            Self::Verified => "verified",
            Self::NotDone => "not_done",
            Self::CannotTell => "cannot_tell",
        }
    }

    /// The decision a model wrote, any case, surrounding spaces allowed.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|d| d.as_str() == s)
    }

    /// What may be decided about `input`. An entry a live duty follows:
    /// only `followed` or `no_work`, so a look never puts a card next to the
    /// duty. Any other entry: `new_card`, `on_card`, `done`, `no_work`,
    /// `covered` only while a session works (`any_working`), and `followed`
    /// on a finished turn (its checks reported with `verify`). A landed
    /// card: `verified`, `not_done`, `cannot_tell`.
    #[must_use]
    pub fn allowed(input: &LookInput, any_working: bool) -> Vec<Self> {
        match input.kind {
            InputKind::Landed => vec![Self::Verified, Self::NotDone, Self::CannotTell],
            InputKind::Journal if input.followed_by.is_some() => {
                vec![Self::Followed, Self::NoWork]
            }
            InputKind::Journal => {
                let mut allowed = vec![Self::NewCard, Self::OnCard];
                if any_working {
                    allowed.push(Self::Covered);
                }
                if input.finished_turn {
                    allowed.push(Self::Followed);
                }
                allowed.extend([Self::Done, Self::NoWork]);
                allowed
            }
        }
    }
}

/// The inputs of one look, in the order the prompt lists them: finished
/// turns earlier looks never judged, the journal window, the urgent reports
/// from beyond it (each within the windows the prompt shows; a message the
/// developer wrote to doppel is not an input), then every landed card.
#[must_use]
pub fn look_inputs(
    unjudged: &[JournalEntry],
    journal: &[JournalEntry],
    urgent: &[JournalEntry],
    ledger: &Ledger,
) -> Vec<LookInput> {
    let earlier = unjudged.iter().take(MAX_JOURNAL_ENTRIES).map(|e| (e, true));
    let now = journal
        .iter()
        .take(MAX_JOURNAL_ENTRIES)
        .chain(urgent.iter().take(MAX_URGENT_JOURNAL_ENTRIES))
        .map(|e| (e, false));
    let mut seen = BTreeSet::new();
    let mut inputs: Vec<LookInput> = earlier
        .chain(now)
        .filter(|(e, _)| e.kind != JournalKind::UserMessage)
        .filter(|(e, _)| seen.insert(e.seq))
        .map(|(e, unjudged)| LookInput::journal(e, unjudged))
        .collect();
    // A card from outside text is the developer's to settle (plan 70
    // §3.2): the look may not touch it, so it is nothing to decide.
    inputs.extend(
        ledger
            .items
            .iter()
            .filter(|i| i.status == ItemStatus::Landed && !i.outside_input)
            .map(|i| LookInput::landed(&i.id)),
    );
    inputs
}

/// Whether any input may be decided `followed`: then the job explains it.
#[must_use]
pub fn offers_followed(inputs: &[LookInput]) -> bool {
    inputs
        .iter()
        .any(|i| i.kind == InputKind::Journal && (i.finished_turn || i.followed_by.is_some()))
}

/// The look's answer schema, built from its own inputs: `dispositions`
/// requires every id with the values [`Disposition::allowed`] gives it,
/// and an op's `inputs` may name only this run's journal ids. The op item
/// is [`ops_schema_for`]'s with the look's ops; `sources` and `watch` are
/// left out (code fills them), and there is no `reply`. With no inputs,
/// `dispositions` is left out altogether (an object without properties is
/// not certain to pass Codex's strict mode) and `inputs` can only be null.
#[must_use]
pub fn look_schema(inputs: &[LookInput], escalate: bool, any_working: bool) -> Value {
    let mut ops: Vec<&str> = LOOK_OPS.to_vec();
    if escalate {
        ops.insert(5, ESCALATE_OP);
    }
    let mut item = ops_schema_for(&ops, &[])["properties"]["ops"]["items"].clone();
    if let Some(properties) = item["properties"].as_object_mut() {
        properties.shift_remove("sources");
        properties.shift_remove("watch");
        let journal_ids: Vec<&str> = inputs
            .iter()
            .filter(|i| i.kind == InputKind::Journal)
            .map(|i| i.id.as_str())
            .collect();
        properties.insert(
            "inputs".into(),
            if journal_ids.is_empty() {
                json!({ "type": "null" })
            } else {
                json!({
                    "type": ["array", "null"],
                    "items": { "type": "string", "enum": journal_ids }
                })
            },
        );
    }
    if let Some(required) = item["required"].as_array_mut() {
        required.retain(|r| r != "sources" && r != "watch");
        required.push(json!("inputs"));
    }
    let ops_schema = json!({ "type": "array", "items": item });
    if inputs.is_empty() {
        return json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["ops"],
            "properties": { "ops": ops_schema }
        });
    }
    let mut decisions = serde_json::Map::new();
    for input in inputs {
        let allowed: Vec<&str> = Disposition::allowed(input, any_working)
            .into_iter()
            .map(Disposition::as_str)
            .collect();
        decisions.insert(
            input.id.clone(),
            json!({ "type": "string", "enum": allowed }),
        );
    }
    let ids: Vec<&str> = inputs.iter().map(|i| i.id.as_str()).collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["dispositions", "ops"],
        "properties": {
            "dispositions": {
                "type": "object",
                "additionalProperties": false,
                "required": ids,
                "properties": decisions
            },
            "ops": ops_schema
        }
    })
}

/// Takes every op a look was not offered out of its answer: a harness that
/// reads the schema from the prompt (OpenCode) can still return one.
pub fn drop_unoffered(ops: &mut DoppelOps) {
    ops.ops.retain(|op| {
        LOOK_OPS
            .iter()
            .chain([&ESCALATE_OP])
            .any(|offered| is_op(op, offered))
    });
}

fn is_op(op: &DoppelOp, kind: &str) -> bool {
    op.op.trim().eq_ignore_ascii_case(kind)
}

/// Whether an `add` in `ops` lists `input` in its `inputs`.
fn added_for(ops: &DoppelOps, input: &LookInput) -> bool {
    ops.ops
        .iter()
        .filter(|op| is_op(op, "add"))
        .flat_map(|op| op.inputs.iter().flatten())
        .any(|id| input.named(id))
}

/// Whether `ops` has a `kind` op whose `id` names `input`.
fn targets(ops: &DoppelOps, kind: &str, input: &LookInput) -> bool {
    ops.ops
        .iter()
        .filter(|op| is_op(op, kind))
        .filter_map(|op| op.id.as_deref())
        .any(|id| input.named(id))
}

/// Refuse a look's answer, whole, when a decision is missing, is not one
/// this input allows, or is not backed by its op: `new_card` needs an `add`
/// listing the id, `verified` a `resolve` of the card, `not_done` a
/// `reopen`; `covered` needs a session working now (`any_working`);
/// `followed` a live duty for the entry or a `verify` op about it. Ids the
/// look was not shown are ignored (OpenCode has no schema to stop them).
/// `Err` is one plain line naming every problem.
pub fn check_dispositions(
    inputs: &[LookInput],
    ops: &DoppelOps,
    any_working: bool,
) -> Result<(), String> {
    let mut missing = Vec::new();
    let mut wrong = Vec::new();
    let mut unbacked = Vec::new();
    for input in inputs {
        let Some(said) = ops
            .dispositions
            .iter()
            .find(|(id, _)| input.named(id))
            .map(|(_, d)| d)
        else {
            missing.push(input.id.as_str());
            continue;
        };
        let Some(decision) = Disposition::parse(said)
            .filter(|d| Disposition::allowed(input, any_working).contains(d))
        else {
            wrong.push(format!("{} cannot be `{}`", input.id, said.trim()));
            continue;
        };
        let backed = match decision {
            Disposition::NewCard => added_for(ops, input),
            Disposition::Verified => targets(ops, "resolve", input),
            Disposition::NotDone => targets(ops, "reopen", input),
            Disposition::Covered => any_working,
            Disposition::Followed => input.followed_by.is_some() || targets(ops, "verify", input),
            Disposition::OnCard
            | Disposition::Done
            | Disposition::NoWork
            | Disposition::CannotTell => true,
        };
        if !backed {
            let needs = match decision {
                Disposition::NewCard => "an add that lists it",
                Disposition::Verified => "a resolve of the card",
                Disposition::NotDone => "a reopen of the card",
                Disposition::Covered => "a session working now",
                _ => "a verify about it",
            };
            unbacked.push(format!(
                "{} `{}` needs {needs}",
                input.id,
                decision.as_str()
            ));
        }
    }
    let mut problems = Vec::new();
    if !missing.is_empty() {
        problems.push(format!("left out decisions for {}", missing.join(", ")));
    }
    problems.extend(wrong);
    problems.extend(unbacked);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "The look's answer was refused: {}.",
            problems.join("; ")
        ))
    }
}

/// The decision `ops` gives `input`, if it gives one this code knows.
#[must_use]
pub fn decision(ops: &DoppelOps, input: &LookInput) -> Option<Disposition> {
    ops.dispositions
        .iter()
        .find(|(id, _)| input.named(id))
        .and_then(|(_, d)| Disposition::parse(d))
}

/// The finished turns an answer decided `followed` on the strength of its
/// `verify` ops alone (no live duty follows them). The decision counts only
/// once one of the turn's claims is applied; until then the turn is kept
/// unjudged and shown to the next look again.
#[must_use]
pub fn followed_on_a_claim(inputs: &[LookInput], ops: &DoppelOps) -> Vec<u64> {
    inputs
        .iter()
        .filter(|i| i.kind == InputKind::Journal && i.followed_by.is_none())
        .filter(|i| decision(ops, i) == Some(Disposition::Followed))
        .filter_map(|i| i.seq)
        .collect()
}

/// What code fills in from the decisions, so the model never writes it: for
/// each `add`, `inputs` keeps only this run's journal ids (as `j41`),
/// `sources` becomes the fact keys of the watch reports it lists (an ideas
/// report is told apart by its wording, never by its key) and `watch` the
/// watch they share, if they share one. An op that names a landed card by
/// its input id (`c_ab12cd`) is pointed at the card itself.
pub fn fill_from_inputs(inputs: &[LookInput], ops: &mut DoppelOps) {
    for op in &mut ops.ops {
        if is_op(op, "add") {
            let listed: Vec<&LookInput> = inputs
                .iter()
                .filter(|i| i.kind == InputKind::Journal)
                .filter(|i| op.inputs.iter().flatten().any(|id| i.named(id)))
                .collect();
            let sources: Vec<String> = listed
                .iter()
                .filter(|i| i.watch.as_deref() != Some(WATCH_IDEAS))
                .filter_map(|i| i.fact_key.clone())
                .collect();
            let watches: BTreeSet<&str> =
                listed.iter().filter_map(|i| i.watch.as_deref()).collect();
            op.watch = (watches.len() == 1)
                .then(|| watches.iter().next().map(|w| (*w).to_string()))
                .flatten();
            op.sources = (!sources.is_empty()).then_some(sources);
            op.inputs = (!listed.is_empty()).then(|| listed.iter().map(|i| i.id.clone()).collect());
        } else if let Some(id) = op.id.as_deref() {
            if let Some(item_id) = inputs
                .iter()
                .find(|i| i.kind == InputKind::Landed && bare(id) == i.id)
                .and_then(|i| i.item_id.clone())
            {
                op.id = Some(item_id);
            }
        }
    }
}
