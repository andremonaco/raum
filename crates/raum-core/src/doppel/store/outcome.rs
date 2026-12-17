//! The tables of delegated outcomes (enable-proactive-doppel, tasks
//! 5.1–5.6; the logic is `doppel::outcome`).
//!
//! * `outcomes`: one row per outcome, the whole record in `body`. A partial
//!   unique index keeps one live outcome per project, kind and target
//!   (`release:0.3.0`), and another one per owner's message
//!   (`source_seq`): the same order, a restart or a second delivery never
//!   opens a second one.
//! * `outcome_checks`: each required check as it stands, one row per
//!   outcome and check, rewritten from the record on every write.
//! * `outcome_evidence`: what was observed about a check, one row each time
//!   its status, line, commit or terms changed; the newest
//!   [`EVIDENCE_KEEP`] per outcome are kept.
//!
//! Every per-project row keeps its whole record as JSON in `body`; the
//! other columns index it. All three tables are per project ([`TABLES`]):
//! `forget` clears them, adopting a removed project carries them.

use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::{DbError, DoppelStore, ensure_live, sql_int};
use crate::doppel::outcome::{
    CheckEvidence, CheckKey, CheckStatus, MAX_LIVE_OUTCOMES, NewOutcome, Outcome, OutcomeCheck,
    outcome_id,
};
use crate::store::StoreError;

#[cfg(test)]
mod tests;

/// The schema of this module, to be appended to `MIGRATIONS` as one
/// migration. Every statement is `IF NOT EXISTS`, so running it again (a
/// development database brought back to migration 3) changes nothing.
pub(super) const MIGRATION: &str = "CREATE TABLE IF NOT EXISTS outcomes (
        project TEXT NOT NULL,
        id TEXT NOT NULL,
        kind TEXT NOT NULL,
        target TEXT NOT NULL,
        state TEXT NOT NULL,
        revision INTEGER NOT NULL,
        source_seq INTEGER,
        due_ms INTEGER,
        next_due_ms INTEGER NOT NULL,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        body TEXT NOT NULL,
        PRIMARY KEY (project, id)
     ) WITHOUT ROWID;
     CREATE UNIQUE INDEX IF NOT EXISTS outcomes_live_target
        ON outcomes (project, kind, target)
        WHERE state IN ('accepted', 'active', 'waiting', 'paused', 'verified');
     CREATE UNIQUE INDEX IF NOT EXISTS outcomes_by_source
        ON outcomes (project, source_seq) WHERE source_seq IS NOT NULL;
     CREATE INDEX IF NOT EXISTS outcomes_due ON outcomes (project, state, next_due_ms);
     CREATE TABLE IF NOT EXISTS outcome_checks (
        project TEXT NOT NULL,
        outcome_id TEXT NOT NULL,
        key TEXT NOT NULL,
        revision INTEGER NOT NULL,
        status TEXT NOT NULL,
        head TEXT,
        observed_at_ms INTEGER,
        body TEXT NOT NULL,
        PRIMARY KEY (project, outcome_id, key)
     ) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS outcome_evidence (
        id INTEGER PRIMARY KEY,
        project TEXT NOT NULL,
        outcome_id TEXT NOT NULL,
        check_key TEXT NOT NULL,
        revision INTEGER NOT NULL,
        head TEXT,
        status TEXT NOT NULL,
        observed_at_ms INTEGER NOT NULL,
        body TEXT NOT NULL
     );
     CREATE INDEX IF NOT EXISTS outcome_evidence_by_outcome
        ON outcome_evidence (project, outcome_id, id);";

/// The per-project tables of this module: for `PROJECT_TABLES` and
/// `DATA_TABLES`.
pub(super) const TABLES: &[&str] = &["outcomes", "outcome_checks", "outcome_evidence"];

/// Evidence rows kept per outcome, newest first.
pub const EVIDENCE_KEEP: usize = 200;
/// An ended outcome is kept this long after its last change.
pub const ENDED_KEEP_MS: u64 = 365 * 24 * 60 * 60 * 1000;

const LIVE_STATES: &str = "('accepted', 'active', 'waiting', 'paused', 'verified')";

/// What accepting an outcome did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Accepted {
    /// Written now.
    New(Box<Outcome>),
    /// The same message opened it before, or the same result is live
    /// already: nothing new is written.
    Existing(Box<Outcome>),
    /// Not written, and why, in the owner's words.
    Refused(&'static str),
}

/// Which outcomes to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutcomeFilter {
    Live,
    LiveOrUpdatedSince(u64),
    All,
}

/// What an update did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Updated {
    Changed(Box<Outcome>),
    /// Nothing to write, or it has ended: an ended outcome takes no change.
    Unchanged(Box<Outcome>),
    Missing,
    /// The change names a result another live outcome has.
    Conflict,
}

/// One stored observation of a check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceRecord {
    pub key: CheckKey,
    pub status: CheckStatus,
    pub evidence: CheckEvidence,
}

impl DoppelStore {
    /// Record a delegated outcome, in one transaction: the message that
    /// opened one already, or a live outcome with the same result, returns
    /// that one; more than [`MAX_LIVE_OUTCOMES`] live ones are refused.
    pub fn accept_outcome(
        &self,
        slug: &str,
        new: &NewOutcome,
        now_ms: u64,
    ) -> Result<Accepted, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            if let Some(seq) = new.source.message_seq {
                let opened: Option<Outcome> = read_bodies(
                    &tx,
                    "SELECT body FROM outcomes WHERE project = ?1 AND source_seq = ?2",
                    params![slug, sql_int(seq)],
                )?
                .pop();
                if let Some(o) = opened {
                    return Ok(Accepted::Existing(Box::new(o)));
                }
            }
            let target = new.target();
            let live: Vec<Outcome> = read_bodies(
                &tx,
                &format!(
                    "SELECT body FROM outcomes WHERE project = ?1 AND state IN {LIVE_STATES}
                     ORDER BY created_at_ms, id"
                ),
                params![slug],
            )?;
            if let Some(o) = live.into_iter().find(|o| o.target() == target) {
                return Ok(Accepted::Existing(Box::new(o)));
            }
            let live_rows: i64 = tx.query_row(
                &format!(
                    "SELECT COUNT(*) FROM outcomes WHERE project = ?1 AND state IN {LIVE_STATES}"
                ),
                params![slug],
                |r| r.get(0),
            )?;
            if usize::try_from(live_rows).unwrap_or(usize::MAX) >= MAX_LIVE_OUTCOMES {
                return Ok(Accepted::Refused(
                    "three results are open in this project already: close or cancel one first",
                ));
            }
            let mut id = String::new();
            for n in 0..16 {
                let candidate = outcome_id(slug, &target, now_ms + n);
                if read_outcome(&tx, slug, &candidate)?.is_none() {
                    id = candidate;
                    break;
                }
            }
            if id.is_empty() {
                return Ok(Accepted::Refused("try again in a moment"));
            }
            let outcome = new.clone().into_outcome(id, now_ms);
            write_outcome(&tx, slug, &outcome, None)?;
            prune(&tx, slug, now_ms)?;
            tx.commit()?;
            Ok(Accepted::New(Box::new(outcome)))
        })?)
    }

    /// The project's outcomes, oldest first.
    pub fn outcomes(&self, slug: &str, filter: OutcomeFilter) -> Vec<Outcome> {
        let since = match filter {
            OutcomeFilter::Live => None,
            OutcomeFilter::LiveOrUpdatedSince(ms) => Some(sql_int(ms)),
            OutcomeFilter::All => Some(0),
        };
        self.read_or_empty(slug, |conn| {
            read_bodies(conn, &format!(
                "SELECT body FROM outcomes WHERE project = ?1 AND (state IN {LIVE_STATES} OR updated_at_ms >= ?2)
                 ORDER BY created_at_ms, id"
            ), params![slug, since])
        })
    }

    pub fn outcome(&self, slug: &str, id: &str) -> Option<Outcome> {
        self.read_or_empty(slug, |conn| {
            Ok(read_outcome(conn, slug, id)?.into_iter().collect())
        })
        .pop()
    }

    /// Live, unpaused outcomes whose next read is due at `now_ms`, the
    /// earliest first: what a heartbeat reconciles.
    pub fn outcomes_due(&self, slug: &str, now_ms: u64) -> Vec<Outcome> {
        self.read_or_empty(slug, |conn| {
            read_bodies(
                conn,
                &format!(
                    "SELECT body FROM outcomes WHERE project = ?1 AND state IN {LIVE_STATES}
                       AND state != 'paused' AND next_due_ms <= ?2
                     ORDER BY next_due_ms, id"
                ),
                params![slug, sql_int(now_ms)],
            )
        })
    }

    /// Change one outcome in one transaction: `f` returns whether it
    /// changed anything. An ended outcome takes no change; the id, kind,
    /// source and creation stay; the revision never goes back. Evidence is
    /// appended for each check whose status, line, commit or terms changed.
    pub fn update_outcome(
        &self,
        slug: &str,
        id: &str,
        now_ms: u64,
        mut f: impl FnMut(&mut Outcome) -> bool,
    ) -> Result<Updated, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let Some(before) = read_outcome(&tx, slug, id)? else {
                return Ok(Updated::Missing);
            };
            if !before.state.is_live() {
                return Ok(Updated::Unchanged(Box::new(before)));
            }
            let mut o = before.clone();
            if !f(&mut o) {
                return Ok(Updated::Unchanged(Box::new(before)));
            }
            o.id.clone_from(&before.id);
            o.kind = before.kind;
            o.created_at_ms = before.created_at_ms;
            o.source.clone_from(&before.source);
            o.revision = o.revision.max(before.revision);
            o.updated_at_ms = o.updated_at_ms.max(before.updated_at_ms);
            if !o.state.is_live() && o.closed_at_ms.is_none() {
                o.closed_at_ms = Some(now_ms);
            }
            if o == before {
                return Ok(Updated::Unchanged(Box::new(before)));
            }
            if o.state.is_live() && o.target() != before.target() {
                let taken: i64 = tx.query_row(
                    &format!(
                        "SELECT COUNT(*) FROM outcomes WHERE project = ?1 AND id != ?2
                           AND kind = ?3 AND target = ?4 AND state IN {LIVE_STATES}"
                    ),
                    params![slug, id, o.kind.as_str(), o.target()],
                    |r| r.get(0),
                )?;
                if taken > 0 {
                    return Ok(Updated::Conflict);
                }
            }
            write_outcome(&tx, slug, &o, Some(&before))?;
            prune(&tx, slug, now_ms)?;
            tx.commit()?;
            Ok(Updated::Changed(Box::new(o)))
        })?)
    }

    /// The newest `limit` observations of an outcome, newest first.
    pub fn outcome_evidence(&self, slug: &str, id: &str, limit: usize) -> Vec<EvidenceRecord> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.read_or_empty(slug, |conn| {
            read_bodies(
                conn,
                "SELECT body FROM outcome_evidence WHERE project = ?1 AND outcome_id = ?2
                 ORDER BY id DESC LIMIT ?3",
                params![slug, id, limit],
            )
        })
    }

    /// Each required check of an outcome as its own row says.
    pub fn outcome_check_rows(&self, slug: &str, id: &str) -> Vec<OutcomeCheck> {
        self.read_or_empty(slug, |conn| {
            read_bodies(
                conn,
                "SELECT body FROM outcome_checks WHERE project = ?1 AND outcome_id = ?2
                 ORDER BY key",
                params![slug, id],
            )
        })
    }
}

// ---- rows ------------------------------------------------------------------

/// The bodies `sql` selects as `T`; a body that is not text or does not
/// parse is skipped.
fn read_bodies<T: DeserializeOwned>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<T>, DbError> {
    let bodies: Vec<Option<String>> = conn
        .prepare_cached(sql)?
        .query_map(params, |r| {
            Ok(r.get_ref(0)?.as_str().ok().map(str::to_owned))
        })?
        .collect::<Result<_, _>>()?;
    let total = bodies.len();
    let rows: Vec<T> = bodies
        .iter()
        .flatten()
        .filter_map(|b| serde_json::from_str(b).ok())
        .collect();
    if rows.len() < total {
        warn!(
            skipped = total - rows.len(),
            "doppel: outcome rows that did not parse were skipped"
        );
    }
    Ok(rows)
}

fn read_outcome(conn: &Connection, slug: &str, id: &str) -> Result<Option<Outcome>, DbError> {
    let body: Option<String> = conn
        .query_row(
            "SELECT body FROM outcomes WHERE project = ?1 AND id = ?2",
            params![slug, id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(body.and_then(|b| serde_json::from_str(&b).ok()))
}

/// Write the record, its check rows, and evidence for each check that
/// changed since `before`.
fn write_outcome(
    tx: &Transaction<'_>,
    slug: &str,
    o: &Outcome,
    before: Option<&Outcome>,
) -> Result<(), DbError> {
    tx.execute(
        "INSERT INTO outcomes (project, id, kind, target, state, revision, source_seq, due_ms,
            next_due_ms, created_at_ms, updated_at_ms, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT (project, id) DO UPDATE SET
            kind = excluded.kind, target = excluded.target, state = excluded.state,
            revision = excluded.revision, source_seq = excluded.source_seq,
            due_ms = excluded.due_ms, next_due_ms = excluded.next_due_ms,
            updated_at_ms = excluded.updated_at_ms, body = excluded.body",
        params![
            slug,
            o.id,
            o.kind.as_str(),
            o.target(),
            o.state.as_str(),
            i64::from(o.revision),
            o.source.message_seq.map(sql_int),
            o.due.as_ref().map(|d| sql_int(d.due_ms)),
            sql_int(o.next.due_ms),
            sql_int(o.created_at_ms),
            sql_int(o.updated_at_ms),
            serde_json::to_string(o)?,
        ],
    )?;
    let old: BTreeMap<CheckKey, &OutcomeCheck> = before
        .map(|b| b.checks.iter().map(|c| (c.key.clone(), c)).collect())
        .unwrap_or_default();
    for check in &o.checks {
        let key = check.key.as_key();
        let head = check.evidence.as_ref().and_then(|e| e.revision.clone());
        tx.execute(
            "INSERT INTO outcome_checks (project, outcome_id, key, revision, status, head,
                observed_at_ms, body)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (project, outcome_id, key) DO UPDATE SET
                revision = excluded.revision, status = excluded.status, head = excluded.head,
                observed_at_ms = excluded.observed_at_ms, body = excluded.body",
            params![
                slug,
                o.id,
                key,
                i64::from(o.revision),
                check.status.as_str(),
                head,
                check.evidence.as_ref().map(|e| sql_int(e.observed_at_ms)),
                serde_json::to_string(check)?,
            ],
        )?;
        let Some(evidence) = &check.evidence else {
            continue;
        };
        let changed = old.get(&check.key).is_none_or(|prev| {
            prev.status != check.status
                || prev.evidence.as_ref().is_none_or(|p| {
                    p.text != evidence.text
                        || p.revision != evidence.revision
                        || p.terms_revision != evidence.terms_revision
                })
        });
        if changed {
            let record = EvidenceRecord {
                key: check.key.clone(),
                status: check.status,
                evidence: evidence.clone(),
            };
            tx.execute(
                "INSERT INTO outcome_evidence (project, outcome_id, check_key, revision, head,
                    status, observed_at_ms, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    slug,
                    o.id,
                    key,
                    i64::from(evidence.terms_revision),
                    evidence.revision,
                    check.status.as_str(),
                    sql_int(evidence.observed_at_ms),
                    serde_json::to_string(&record)?,
                ],
            )?;
        }
    }
    // Checks the terms no longer require.
    let keep: Vec<String> = o.checks.iter().map(|c| c.key.as_key()).collect();
    let stored: Vec<String> = tx
        .prepare_cached("SELECT key FROM outcome_checks WHERE project = ?1 AND outcome_id = ?2")?
        .query_map(params![slug, o.id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for key in stored.iter().filter(|k| !keep.contains(k)) {
        tx.execute(
            "DELETE FROM outcome_checks WHERE project = ?1 AND outcome_id = ?2 AND key = ?3",
            params![slug, o.id, key],
        )?;
    }
    tx.execute(
        "DELETE FROM outcome_evidence WHERE project = ?1 AND outcome_id = ?2 AND id NOT IN (
            SELECT id FROM outcome_evidence WHERE project = ?1 AND outcome_id = ?2
            ORDER BY id DESC LIMIT ?3)",
        params![slug, o.id, i64::try_from(EVIDENCE_KEEP).unwrap_or(i64::MAX)],
    )?;
    Ok(())
}

/// Ended outcomes unchanged for [`ENDED_KEEP_MS`] go, with their rows.
fn prune(tx: &Transaction<'_>, slug: &str, now_ms: u64) -> Result<(), DbError> {
    let before = sql_int(now_ms.saturating_sub(ENDED_KEEP_MS));
    let ended: Vec<String> = tx
        .prepare_cached(&format!(
            "SELECT id FROM outcomes WHERE project = ?1 AND state NOT IN {LIVE_STATES}
               AND updated_at_ms < ?2"
        ))?
        .query_map(params![slug, before], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    for id in ended {
        for table in ["outcome_evidence", "outcome_checks"] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE project = ?1 AND outcome_id = ?2"),
                params![slug, id],
            )?;
        }
        tx.execute(
            "DELETE FROM outcomes WHERE project = ?1 AND id = ?2",
            params![slug, id],
        )?;
    }
    Ok(())
}
