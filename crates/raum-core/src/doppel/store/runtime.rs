//! The app-wide `runtime_state` and `runtime_gaps` tables: when doppel was
//! last alive, when raum quit, what was cut off, and the spans in which
//! doppel did not run ([`RuntimeGap`]). Not per project, so neither is in
//! `PROJECT_TABLES`: adoption and `forget` leave them alone.

use rusqlite::{OptionalExtension, TransactionBehavior, params};
use tracing::warn;

use super::{DbError, DoppelStore};
use crate::doppel::runtime::{MAX_GAPS, RuntimeGap};
use crate::store::StoreError;

fn to_i64(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

impl DoppelStore {
    /// One value of `runtime_state`. `None` when unset or unreadable.
    pub fn runtime_get(&self, key: &str) -> Option<String> {
        self.with_db(None, |conn| {
            Ok(conn
                .query_row(
                    "SELECT value FROM runtime_state WHERE key = ?1",
                    [key],
                    |r| r.get::<_, String>(0),
                )
                .optional()?)
        })
        .unwrap_or_else(|e| {
            warn!(key, error = %e, "doppel: runtime state read failed");
            None
        })
    }

    /// A number kept in `runtime_state`; 0 when unset or not a number.
    pub fn runtime_ms(&self, key: &str) -> u64 {
        self.runtime_get(key)
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0)
    }

    /// Write several `runtime_state` values in one transaction; `None`
    /// deletes the key.
    pub fn runtime_set(&self, values: &[(&str, Option<&str>)]) -> Result<(), StoreError> {
        Ok(self.with_db(None, |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for (key, value) in values {
                match value {
                    Some(value) => tx.execute(
                        "INSERT INTO runtime_state (key, value) VALUES (?1, ?2)
                         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                        params![key, value],
                    )?,
                    None => tx.execute("DELETE FROM runtime_state WHERE key = ?1", [key])?,
                };
            }
            tx.commit()?;
            Ok(())
        })?)
    }

    /// Store `gap` (its `id` is ignored) and keep the newest [`MAX_GAPS`].
    /// Returns its row id.
    pub fn record_gap(&self, gap: &RuntimeGap) -> Result<i64, StoreError> {
        let body = serde_json::to_string(&RuntimeGap {
            id: 0,
            ..gap.clone()
        })
        .map_err(DbError::from)?;
        Ok(self.with_db(None, |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "INSERT INTO runtime_gaps (from_ms, to_ms, clean, body) VALUES (?1, ?2, ?3, ?4)",
                params![to_i64(gap.from_ms), to_i64(gap.to_ms), gap.clean, body],
            )?;
            let id = tx.last_insert_rowid();
            tx.execute(
                "DELETE FROM runtime_gaps WHERE id NOT IN
                   (SELECT id FROM runtime_gaps ORDER BY to_ms DESC, id DESC LIMIT ?1)",
                [i64::try_from(MAX_GAPS).unwrap_or(i64::MAX)],
            )?;
            tx.commit()?;
            Ok(id)
        })?)
    }

    /// Replace the stored record of gap `id` with `gap` (what was caught up
    /// on after it). A gap no longer kept is left alone.
    pub fn update_gap(&self, id: i64, gap: &RuntimeGap) -> Result<(), StoreError> {
        let body = serde_json::to_string(&RuntimeGap {
            id: 0,
            ..gap.clone()
        })
        .map_err(DbError::from)?;
        Ok(self.with_db(None, |conn| {
            conn.execute(
                "UPDATE runtime_gaps SET from_ms = ?2, to_ms = ?3, clean = ?4, body = ?5
                 WHERE id = ?1",
                params![id, to_i64(gap.from_ms), to_i64(gap.to_ms), gap.clean, body],
            )?;
            Ok(())
        })?)
    }

    /// Gaps that overlap `[from_ms, to_ms]`, oldest first. Rows that do
    /// not parse are skipped.
    pub fn gaps_between(&self, from_ms: u64, to_ms: u64) -> Vec<RuntimeGap> {
        self.with_db(None, |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, body FROM runtime_gaps WHERE to_ms >= ?1 AND from_ms <= ?2
                 ORDER BY from_ms, id",
            )?;
            let rows = stmt.query_map(params![to_i64(from_ms), to_i64(to_ms)], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get_ref(1)?.as_str().ok().map(str::to_owned),
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, body) = row?;
                match body.map(|b| serde_json::from_str::<RuntimeGap>(&b)) {
                    Some(Ok(gap)) => out.push(RuntimeGap { id, ..gap }),
                    _ => warn!("doppel: a stored gap does not parse; skipped"),
                }
            }
            Ok(out)
        })
        .unwrap_or_else(|e| {
            warn!(error = %e, "doppel: reading gaps failed");
            Vec::new()
        })
    }
}

#[cfg(test)]
mod tests;
