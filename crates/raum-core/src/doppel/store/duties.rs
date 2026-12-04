//! The `duties` table: what doppel owes ([`Duty`]), one row per duty. The
//! whole record is the row's `body`; the other columns index it and are
//! rewritten from it on every write. A partial unique index keeps one live
//! duty per project, kind and subject.

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use tracing::warn;

use super::{DbError, DoppelStore, ensure_live};
use crate::doppel::duty::{
    DUTY_KEEP_MS, Duty, DutyKind, MAX_LIVE_PER_KIND, NewDuty, Opened, duty_id,
};
use crate::store::StoreError;

#[cfg(test)]
mod tests;

/// Which duties [`DoppelStore::duties`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DutyFilter {
    /// Open, waiting or blocked.
    Live,
    /// Changed at or after this time, in any state.
    TouchedSince(u64),
    /// Done or dropped at or after this time.
    ClosedSince(u64),
    All,
}

const LIVE_STATES: &str = "('open', 'waiting', 'blocked')";
const CLOSED_STATES: &str = "('done', 'dropped')";

impl DoppelStore {
    /// The project's duties, oldest first. Rows that do not parse are
    /// skipped.
    pub fn duties(&self, slug: &str, filter: DutyFilter) -> Vec<Duty> {
        self.read_or_empty(slug, |conn| read_duties(conn, slug, filter))
    }

    /// Open a duty, in one transaction: a subject already owed returns that
    /// duty ([`Opened::Existing`]: for a kind that recurs or a check at a
    /// revision, the live row; for the others, any row); a kind this build
    /// does not know, or a kind with [`MAX_LIVE_PER_KIND`] live rows
    /// already, is refused. A recurring kind's new row `follows` the newest
    /// settled one of its subject. Settled rows older than
    /// [`DUTY_KEEP_MS`] are deleted on the way.
    pub fn open_duty(&self, slug: &str, new: NewDuty, now_ms: u64) -> Result<Opened, StoreError> {
        if new.kind == DutyKind::Other {
            return Ok(Opened::Refused("a kind this version of raum does not know"));
        }
        if new.subject.trim().is_empty() {
            return Ok(Opened::Refused("a duty needs a subject"));
        }
        let kind = new.kind;
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let rows = subject_rows(&tx, slug, kind, &new.subject)?;
            let owed = if kind.once_per_subject() {
                rows.iter().rev().find(|(_, d)| d.is_some())
            } else {
                rows.iter().rev().find(|(state, _)| is_live_label(state))
            };
            if let Some((_, duty)) = owed {
                return Ok(match duty {
                    Some(duty) => Opened::Existing(duty.clone()),
                    None => Opened::Refused("an unreadable duty holds this subject"),
                });
            }
            if new.state.is_live() && live_count(&tx, slug, kind)? >= MAX_LIVE_PER_KIND {
                return Ok(Opened::Refused("too many open duties of this kind"));
            }
            let follows = if kind.recurs() {
                rows.iter()
                    .rev()
                    .filter(|(state, _)| !is_live_label(state))
                    .find_map(|(_, d)| d.as_ref().map(|d| d.id.clone()))
            } else {
                None
            };
            let mut at = now_ms;
            let id = loop {
                let id = duty_id(kind, &new.subject, at);
                if !id_taken(&tx, slug, &id)? {
                    break id;
                }
                at += 1;
            };
            let duty = new.clone().into_duty(id, now_ms, follows);
            write_duty(&tx, slug, &duty, true)?;
            prune(&tx, slug, now_ms)?;
            tx.commit()?;
            Ok(Opened::New(duty))
        })?)
    }

    /// Change one duty. `f` returns whether it changed anything; only then
    /// is the row written: `updated_at_ms` set, `closed_at_ms` set on
    /// entering done or dropped (cleared when it is live again),
    /// `step_since_ms` and `actor_since_ms` reset when the step or who acts
    /// next changed, evidence trimmed, the index columns rewritten. Its id,
    /// kind, subject and start stay. `None`: no such duty, or one this
    /// build cannot rewrite (unreadable, or a kind it does not know).
    pub fn update_duty(
        &self,
        slug: &str,
        id: &str,
        now_ms: u64,
        mut f: impl FnMut(&mut Duty) -> bool,
    ) -> Result<Option<Duty>, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let body: Option<Option<String>> = tx
                .query_row(
                    "SELECT body FROM duties WHERE project = ?1 AND id = ?2",
                    params![slug, id],
                    |r| Ok(r.get_ref(0)?.as_str().ok().map(str::to_owned)),
                )
                .optional()?;
            let Some(before) = body
                .flatten()
                .and_then(|b| serde_json::from_str::<Duty>(&b).ok())
            else {
                return Ok(None);
            };
            // An older raum never rewrites a kind it does not know.
            if before.kind == DutyKind::Other {
                return Ok(None);
            }
            let mut duty = before.clone();
            if !f(&mut duty) {
                return Ok(Some(before));
            }
            settle_fields(&before, &mut duty, now_ms);
            write_duty(&tx, slug, &duty, false)?;
            tx.commit()?;
            Ok(Some(duty))
        })?)
    }
}

/// What `update_duty` sets after `f`, from the record before.
fn settle_fields(before: &Duty, duty: &mut Duty, now_ms: u64) {
    duty.id.clone_from(&before.id);
    duty.kind = before.kind;
    duty.subject.clone_from(&before.subject);
    duty.created_at_ms = before.created_at_ms;
    duty.updated_at_ms = now_ms;
    if duty.state.is_live() {
        duty.closed_at_ms = None;
    } else if before.state.is_live() || duty.closed_at_ms.is_none() {
        duty.closed_at_ms = Some(now_ms);
    }
    if duty.step != before.step {
        duty.step_since_ms = now_ms;
    }
    if duty.next_actor != before.next_actor {
        duty.actor_since_ms = now_ms;
    }
    duty.trim_evidence();
}

fn is_live_label(state: &str) -> bool {
    matches!(state, "open" | "waiting" | "blocked")
}

fn as_sql(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

/// Every row of `subject`, oldest first: its state column and its record
/// when that parses.
fn subject_rows(
    tx: &Transaction<'_>,
    slug: &str,
    kind: DutyKind,
    subject: &str,
) -> Result<Vec<(String, Option<Duty>)>, DbError> {
    let rows: Vec<(String, Option<String>)> = tx
        .prepare_cached(
            "SELECT state, body FROM duties WHERE project = ?1 AND kind = ?2 AND subject = ?3
             ORDER BY created_at_ms, id",
        )?
        .query_map(params![slug, kind.as_str(), subject], |r| {
            Ok((r.get(0)?, r.get_ref(1)?.as_str().ok().map(str::to_owned)))
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .map(|(state, body)| (state, body.and_then(|b| serde_json::from_str(&b).ok())))
        .collect())
}

fn live_count(tx: &Transaction<'_>, slug: &str, kind: DutyKind) -> Result<usize, DbError> {
    let n: i64 = tx.query_row(
        &format!(
            "SELECT COUNT(*) FROM duties WHERE project = ?1 AND kind = ?2 AND state IN {LIVE_STATES}"
        ),
        params![slug, kind.as_str()],
        |r| r.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

fn id_taken(tx: &Transaction<'_>, slug: &str, id: &str) -> Result<bool, DbError> {
    Ok(tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM duties WHERE project = ?1 AND id = ?2)",
        params![slug, id],
        |r| r.get(0),
    )?)
}

/// Insert (`fresh`) or rewrite one duty: the index columns from the record.
fn write_duty(tx: &Transaction<'_>, slug: &str, duty: &Duty, fresh: bool) -> Result<(), DbError> {
    let body = serde_json::to_string(duty)?;
    let columns = params![
        slug,
        duty.id,
        duty.kind.as_str(),
        duty.subject,
        duty.state.as_str(),
        duty.next_actor.as_str(),
        duty.due_ms.map(as_sql),
        duty.retry_at_ms.map(as_sql),
        as_sql(duty.created_at_ms),
        as_sql(duty.updated_at_ms),
        body,
    ];
    if fresh {
        tx.execute(
            "INSERT INTO duties (project, id, kind, subject, state, next_actor, due_ms,
                retry_at_ms, created_at_ms, updated_at_ms, body)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            columns,
        )?;
    } else {
        tx.execute(
            "UPDATE duties SET kind = ?3, subject = ?4, state = ?5, next_actor = ?6, due_ms = ?7,
                retry_at_ms = ?8, created_at_ms = ?9, updated_at_ms = ?10, body = ?11
             WHERE project = ?1 AND id = ?2",
            columns,
        )?;
    }
    Ok(())
}

/// Settled duties untouched for [`DUTY_KEEP_MS`] go.
fn prune(tx: &Transaction<'_>, slug: &str, now_ms: u64) -> Result<(), DbError> {
    tx.execute(
        &format!(
            "DELETE FROM duties WHERE project = ?1 AND state IN {CLOSED_STATES}
             AND updated_at_ms < ?2"
        ),
        params![slug, as_sql(now_ms.saturating_sub(DUTY_KEEP_MS))],
    )?;
    Ok(())
}

fn read_duties(conn: &Connection, slug: &str, filter: DutyFilter) -> Result<Vec<Duty>, DbError> {
    let (clause, since) = match filter {
        DutyFilter::Live => (format!("AND state IN {LIVE_STATES}"), None),
        DutyFilter::TouchedSince(t) => ("AND updated_at_ms >= ?2".to_string(), Some(t)),
        DutyFilter::ClosedSince(t) => (
            format!("AND state IN {CLOSED_STATES} AND updated_at_ms >= ?2"),
            Some(t),
        ),
        DutyFilter::All => (String::new(), None),
    };
    let sql =
        format!("SELECT body FROM duties WHERE project = ?1 {clause} ORDER BY created_at_ms, id");
    let mut stmt = conn.prepare_cached(&sql)?;
    let read = |r: &rusqlite::Row<'_>| Ok(r.get_ref(0)?.as_str().ok().map(str::to_owned));
    let bodies: Vec<Option<String>> = match since {
        Some(t) => stmt
            .query_map(params![slug, as_sql(t)], read)?
            .collect::<Result<_, _>>()?,
        None => stmt
            .query_map(params![slug], read)?
            .collect::<Result<_, _>>()?,
    };
    let mut skipped = 0usize;
    let duties: Vec<Duty> = bodies
        .into_iter()
        .filter_map(|b| {
            let duty = b.and_then(|b| serde_json::from_str::<Duty>(&b).ok());
            skipped += usize::from(duty.is_none());
            duty
        })
        .filter(|d| match filter {
            DutyFilter::ClosedSince(t) => {
                !d.state.is_live() && d.closed_at_ms.is_some_and(|c| c >= t)
            }
            _ => true,
        })
        .collect();
    if skipped > 0 {
        warn!(project = slug, skipped, "doppel: skipped unreadable duties");
    }
    Ok(duties)
}
