//! What a look is shown and what it did about it (plan 20 §3.5): every
//! journal entry it is shown and every card that landed is an input with an
//! id (`j41`, `c_ab12cd`). Its ops name the inputs they come from (an
//! `add`'s `inputs`, the id of a `verify`, `resolve` or `reopen`), and code
//! reads from them what the look did about each input ([`disposition`]);
//! the model writes no decision of its own. The schema a look runs with is
//! built from its own ids ([`look_schema`]), and code, not the model, fills
//! what a card comes from ([`fill_from_inputs`]). An input no op names is
//! left as it is: a landed card is shown again at the next look; nothing
//! new is stored.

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

/// One thing a look is shown under "To decide".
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

/// What a look did about an input, as code reads it from the look's ops.
/// An input no op names has none: nothing follows from it, a working
/// session or a live card already has it, or (a landed card) the look
/// could not tell yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Disposition {
    /// An `add` lists it in `inputs`.
    NewCard,
    /// doppel follows it: a live duty does, or a `verify` op reports on the
    /// finished turn.
    Followed,
    /// A landed card the look resolved.
    Verified,
    /// A landed card the look reopened.
    NotDone,
}

impl Disposition {
    pub const ALL: [Self; 4] = [Self::NewCard, Self::Followed, Self::Verified, Self::NotDone];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NewCard => "new_card",
            Self::Followed => "followed",
            Self::Verified => "verified",
            Self::NotDone => "not_done",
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

/// The look's answer schema, built from its own inputs: its ops, and an
/// op's `inputs` may name only this run's journal ids. The op item is
/// [`ops_schema_for`]'s with the look's ops; `sources` and `watch` are left
/// out (code fills them), and there is no `reply`. With no journal input,
/// `inputs` can only be null. Where it may hand a card on, `with` names the
/// cards a fix takes along.
#[must_use]
pub fn look_schema(inputs: &[LookInput], escalate: bool) -> Value {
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
    // The cards a fix takes along (`Ledger::join_cards` decides which).
    if escalate && let Some(properties) = item["properties"].as_object_mut() {
        properties.insert(
            "with".into(),
            json!({ "type": ["array", "null"], "items": { "type": "string" } }),
        );
    }
    if let Some(required) = item["required"].as_array_mut() {
        required.retain(|r| r != "sources" && r != "watch");
        required.push(json!("inputs"));
        if escalate {
            required.push(json!("with"));
        }
    }
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["ops"],
        "properties": { "ops": { "type": "array", "items": item } }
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

/// What `ops` did about `input`, `None` when no op names it. A card added
/// for an entry counts before a claim about it.
#[must_use]
pub fn disposition(ops: &DoppelOps, input: &LookInput) -> Option<Disposition> {
    match input.kind {
        InputKind::Landed if targets(ops, "resolve", input) => Some(Disposition::Verified),
        InputKind::Landed if targets(ops, "reopen", input) => Some(Disposition::NotDone),
        InputKind::Landed => None,
        InputKind::Journal if added_for(ops, input) => Some(Disposition::NewCard),
        InputKind::Journal if input.finished_turn && targets(ops, "verify", input) => {
            Some(Disposition::Followed)
        }
        InputKind::Journal => None,
    }
}

/// The finished turns `ops` follows on the strength of its `verify` ops
/// alone (no card was added for them). Such a turn counts as judged only
/// once one of its claims is applied; until then it is kept unjudged and
/// shown to the next look again.
#[must_use]
pub fn followed_on_a_claim(inputs: &[LookInput], ops: &DoppelOps) -> Vec<u64> {
    inputs
        .iter()
        .filter(|i| disposition(ops, i) == Some(Disposition::Followed))
        .filter_map(|i| i.seq)
        .collect()
}

/// What code fills in from the inputs, so the model never writes it: for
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
