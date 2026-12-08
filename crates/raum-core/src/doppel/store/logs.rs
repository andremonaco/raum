//! The `log_windows` and `log_signatures` tables (plan 60 §3.5): what each
//! fetch of a log target counted, and what doppel keeps about each
//! signature. Counts, classes, places and redacted samples only, never a
//! line of a log. The whole record is the row's `body`; the other columns
//! index it and are rewritten from it on every write. Both tables are in
//! `PROJECT_TABLES` and `DATA_TABLES`, so a re-added project adopts them and
//! `forget` clears them.

use rusqlite::{Connection, TransactionBehavior, params};
use tracing::warn;

use super::{DbError, DoppelStore, ensure_live};
use crate::doppel::logs::{LogWindow, SignatureState};
use crate::store::StoreError;

/// Windows are kept this long, for the 7-day baseline.
pub const LOG_WINDOW_KEEP_MS: u64 = 8 * 24 * 60 * 60 * 1000;
/// A signature not seen for this long is forgotten.
pub const LOG_SIGNATURE_KEEP_MS: u64 = 30 * 24 * 60 * 60 * 1000;

fn to_i64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl DoppelStore {
    /// Store one fetch of `target`, replacing one that started at the same
    /// time, and trim: windows that ended more than
    /// [`LOG_WINDOW_KEEP_MS`] before this one, signatures unseen for
    /// [`LOG_SIGNATURE_KEEP_MS`].
    pub fn append_log_window(
        &self,
        project: &str,
        target: &str,
        window: &LogWindow,
    ) -> Result<(), StoreError> {
        let body = serde_json::to_string(window).map_err(DbError::from)?;
        Ok(self.with_db(Some(project), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, project)?;
            tx.execute(
                "INSERT OR REPLACE INTO log_windows
                   (project, target, start_ms, end_ms, lines_read, error_lines, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    project,
                    target,
                    to_i64(window.start_ms),
                    to_i64(window.end_ms),
                    window.lines_read,
                    window.error_lines,
                    body
                ],
            )?;
            let now = window.end_ms;
            tx.execute(
                "DELETE FROM log_windows WHERE project = ?1 AND end_ms < ?2",
                params![project, to_i64(now.saturating_sub(LOG_WINDOW_KEEP_MS))],
            )?;
            tx.execute(
                "DELETE FROM log_signatures WHERE project = ?1 AND last_seen_ms < ?2",
                params![project, to_i64(now.saturating_sub(LOG_SIGNATURE_KEEP_MS))],
            )?;
            tx.commit()?;
            Ok(())
        })?)
    }

    /// The windows of `target` that ended at or after `since_ms`, oldest
    /// first. Rows that do not parse are skipped.
    pub fn log_windows(&self, project: &str, target: &str, since_ms: u64) -> Vec<LogWindow> {
        self.read_or_empty(project, |conn| {
            read_bodies(
                conn,
                "SELECT body FROM log_windows
                 WHERE project = ?1 AND target = ?2 AND end_ms >= ?3
                 ORDER BY start_ms",
                params![project, target, to_i64(since_ms)],
            )
        })
    }

    /// Write `signatures` of `target`, each replacing the stored one with
    /// its id.
    pub fn upsert_log_signatures(
        &self,
        project: &str,
        target: &str,
        signatures: &[SignatureState],
    ) -> Result<(), StoreError> {
        let rows = signatures
            .iter()
            .map(|s| serde_json::to_string(s).map(|body| (s, body)))
            .collect::<Result<Vec<_>, _>>()
            .map_err(DbError::from)?;
        Ok(self.with_db(Some(project), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, project)?;
            for (s, body) in &rows {
                tx.execute(
                    "INSERT OR REPLACE INTO log_signatures
                       (project, target, id, first_seen_ms, last_seen_ms, body)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        project,
                        target,
                        s.id,
                        to_i64(s.first_seen_ms),
                        to_i64(s.last_seen_ms),
                        body
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })?)
    }

    /// What doppel keeps about each signature of `target`, by id. Rows
    /// that do not parse are skipped.
    pub fn log_signatures(&self, project: &str, target: &str) -> Vec<SignatureState> {
        self.read_or_empty(project, |conn| {
            read_bodies(
                conn,
                "SELECT body FROM log_signatures WHERE project = ?1 AND target = ?2
                 ORDER BY id",
                params![project, target],
            )
        })
    }
}

fn read_bodies<T: serde::de::DeserializeOwned>(
    conn: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
) -> Result<Vec<T>, DbError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(args, |r| Ok(r.get_ref(0)?.as_str().ok().map(str::to_owned)))?;
    let mut out = Vec::new();
    for row in rows {
        match row?.map(|body| serde_json::from_str::<T>(&body)) {
            Some(Ok(value)) => out.push(value),
            _ => warn!("doppel: a stored log row does not parse; skipped"),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
