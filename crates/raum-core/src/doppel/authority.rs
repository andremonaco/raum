//! What a run may do follows what code put into its prompt (plan 70 §3.2).
//!
//! Text written outside the project (an issue, someone else's pull request,
//! a web page, a project file the developer has not approved) can only add
//! cards that wait for the developer. The look that decides what doppel
//! does on its own is assembled without it: outside reports go to a run of
//! their own, and a card made from outside text reaches the look only as
//! its id and sources. Whatever outside text still reaches a prompt makes
//! that run's authority outside ([`RunAuthority`]), computed where the
//! prompt is rendered ([`Rendered`]), so the two cannot drift apart.
//!
//! Everything here is decided from what code recorded (the watch a report
//! came from, the ledger's cards and who works on them, stored origins),
//! never from the text itself.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use crate::config::DoppelConfig;
use crate::doppel::model::{DoppelItem, JournalEntry, JournalKind, Ledger, Reported};
use crate::doppel::origin::Origin;
use crate::doppel::prompt::MAX_JOURNAL_ENTRIES;
use crate::doppel::sources::outside_written;

/// Who stands behind the text of one run's prompt: `outside` once anything
/// in it was written outside the project, with why. A run with outside
/// authority starts nothing on its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunAuthority {
    pub outside: bool,
    pub reasons: Vec<&'static str>,
}

impl RunAuthority {
    /// Something written outside the project went into the prompt.
    pub fn taint(&mut self, reason: &'static str) {
        self.outside = true;
        if !self.reasons.contains(&reason) {
            self.reasons.push(reason);
        }
    }
}

/// A prompt and the authority of the run it is sent to, made together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rendered {
    pub prompt: String,
    pub authority: RunAuthority,
}

/// Reasons a prompt carries outside authority.
pub const REASON_JOURNAL: &str = "a report written outside the project";
pub const REASON_PLAYBOOK: &str = "DOPPEL.md, which the developer has not approved";
pub const REASON_REPO_INSTRUCTIONS: &str =
    "instructions committed in .raum.toml, which the developer has not approved";
pub const REASON_CARD: &str = "a card made from outside text";
pub const REASON_KNOWLEDGE: &str = "a fact nobody can vouch for";

/// The config of a context built without the project's own (tests, the
/// replay): no custom watch or routine is configured, so each counts as
/// outside-written ([`outside_written`]).
#[must_use]
pub fn no_config() -> &'static DoppelConfig {
    static EMPTY: LazyLock<DoppelConfig> = LazyLock::new(DoppelConfig::default);
    &EMPTY
}

/// An origin that cannot vouch for what it stands behind: text a model
/// wrote after reading outside text, or anything stored before origins were
/// recorded.
#[must_use]
pub fn origin_is_outside(origin: Origin) -> bool {
    origin <= Origin::Unknown
}

/// A card made from outside text, or by a run that had read some. Set by
/// raum when the card was added, never by a model.
#[must_use]
pub fn item_is_outside(item: &DoppelItem) -> bool {
    item.outside_input
}

/// A session working on a card from outside text: doppel started it on
/// such a card, or on one whose investigation read web pages (its launch
/// brief carries that text, plan 70 A7). Decided from the ledger only,
/// never from what the session's prompts say.
#[must_use]
pub fn session_is_outside(session: &str, ledger: &Ledger) -> bool {
    !session.is_empty()
        && ledger.items.iter().any(|i| {
            (i.outside_input || i.research_is_outside())
                && i.dispatched
                && i.claimed_by.as_deref() == Some(session)
        })
}

/// Outside-written: a report from a source that may carry outside text, or
/// a session's text while it works on a card from outside text (as recorded
/// when it was journalled, or as the ledger says now). The developer's own
/// messages to doppel never are.
#[must_use]
pub fn entry_is_outside(entry: &JournalEntry, ledger: &Ledger, cfg: &DoppelConfig) -> bool {
    match entry.kind {
        JournalKind::Fact | JournalKind::FactCleared => outside_written(&entry.session, cfg),
        JournalKind::Prompt | JournalKind::Completed | JournalKind::Errored => {
            entry.outside || session_is_outside(&entry.session, ledger)
        }
        JournalKind::UserMessage => false,
    }
}

/// A line of doppel's memory about something from outside text: as the
/// card said when it was remembered, or, for a line kept before that was
/// recorded, by the source it came from.
#[must_use]
pub fn reported_is_outside(m: &Reported, cfg: &DoppelConfig) -> bool {
    m.outside
        .unwrap_or_else(|| outside_written(&m.category, cfg))
}

/// The look's window split by who wrote it: `(clean, outside)`, each in the
/// order given (oldest first).
#[must_use]
pub fn split_window(
    entries: &[JournalEntry],
    ledger: &Ledger,
    cfg: &DoppelConfig,
) -> (Vec<JournalEntry>, Vec<JournalEntry>) {
    entries
        .iter()
        .cloned()
        .partition(|e| !entry_is_outside(e, ledger, cfg))
}

/// Where the outside run reads from: its own cursor, or, before it first
/// ran, where the look's stood.
#[must_use]
pub fn outside_from(ledger: &Ledger) -> u64 {
    ledger.outside_cursor.unwrap_or(ledger.journal_cursor)
}

/// One trigger's two windows over the journal (plan 70 §3.2), each behind
/// its own cursor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Windows {
    /// What the clean look may read: every entry nobody outside the project
    /// wrote after [`Ledger::journal_cursor`], oldest first. The look cuts
    /// its own window from it.
    pub clean: Vec<JournalEntry>,
    /// What the outside run reads: reports written outside the project after
    /// [`outside_from`], oldest first, at most [`MAX_JOURNAL_ENTRIES`], none
    /// that only says one ended (code closes those cards).
    pub outside: Vec<JournalEntry>,
    /// Where the outside run's cursor goes when it succeeds.
    pub outside_to: u64,
    /// The newest entry read: where the look's cursor goes when it read all
    /// of [`Self::clean`].
    pub last_seq: u64,
}

/// Split `entries` (the journal after the older of the two cursors, oldest
/// first) into what each run reads. An entry already consumed by its own
/// run is in neither.
#[must_use]
pub fn windows(entries: &[JournalEntry], ledger: &Ledger, cfg: &DoppelConfig) -> Windows {
    let from_outside = outside_from(ledger);
    let last_seq = entries.last().map_or(0, |e| e.seq);
    let mut w = Windows {
        last_seq: last_seq.max(ledger.journal_cursor),
        ..Windows::default()
    };
    let mut cut = None;
    for e in entries {
        if entry_is_outside(e, ledger, cfg) {
            if e.seq <= from_outside || e.kind == JournalKind::FactCleared || cut.is_some() {
                continue;
            }
            if w.outside.len() == MAX_JOURNAL_ENTRIES {
                cut = w.outside.last().map(|l| l.seq);
            } else {
                w.outside.push(e.clone());
            }
        } else if e.seq > ledger.journal_cursor {
            w.clean.push(e.clone());
        }
    }
    w.outside_to = cut.unwrap_or_else(|| last_seq.max(from_outside));
    w
}

/// The source key a card from this entry is tied to: the report's fact key,
/// `session:<id>` for a session's text, else `journal:<seq>`.
#[must_use]
pub fn source_key(entry: &JournalEntry) -> String {
    match entry.kind {
        JournalKind::Fact | JournalKind::FactCleared => entry
            .key
            .clone()
            .filter(|k| !k.trim().is_empty())
            .unwrap_or_else(|| format!("journal:{}", entry.seq)),
        JournalKind::Prompt | JournalKind::Completed | JournalKind::Errored
            if !entry.session.is_empty() =>
        {
            format!("session:{}", entry.session)
        }
        _ => format!("journal:{}", entry.seq),
    }
}

/// The source keys of the entries an outside run is shown: what each card
/// it adds must be tied to.
#[must_use]
pub fn shown_sources(entries: &[JournalEntry]) -> BTreeSet<String> {
    entries.iter().map(source_key).collect()
}

#[cfg(test)]
mod tests;
