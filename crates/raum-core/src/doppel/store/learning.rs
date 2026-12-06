//! What learning reads (plan 70, gap 9): the `episodes` table (the
//! developer's clicks, and what doppel or an agent did on its own), and the
//! prompts the developer typed, which stay in the journal. Every episode is
//! redacted and clipped here, before the write, and the table is kept by
//! age ([`EPISODE_KEEP_MS`]) with a backstop ([`EPISODE_BACKSTOP`]).

use rusqlite::types::Value as Sql;
use rusqlite::{Connection, TransactionBehavior, params, params_from_iter};
use tracing::warn;

use super::{DbError, DoppelStore, ensure_live, sql_int};
use crate::doppel::learning::{EPISODE_BACKSTOP, EPISODE_KEEP_MS, EPISODE_TEXT_MAX};
use crate::doppel::ledger::clip;
use crate::doppel::model::{Episode, EpisodeKind, JournalEntry, JournalKind};
use crate::doppel::origin::PromptAuthor;
use crate::doppel::secrets::redact_text;
use crate::store::StoreError;

#[cfg(test)]
mod tests;

/// Ids and other short fields of an episode are clipped to this.
const FIELD_MAX: usize = 200;

/// At most this many seqs or ids in one `IN (…)` list.
const IN_CHUNK: usize = 500;

impl DoppelStore {
    /// Keep one episode. Its text and fields are redacted and clipped here,
    /// so nothing unredacted is written; in the same transaction, episodes
    /// older than [`EPISODE_KEEP_MS`] before this one go, and past
    /// [`EPISODE_BACKSTOP`] the oldest. Returns the row id.
    pub fn append_episode(&self, slug: &str, episode: &Episode) -> Result<i64, StoreError> {
        let mut episode = scrubbed(episode);
        let id = self.with_db(Some(slug), |conn| {
            ensure_live(conn, slug)?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            episode.id = 0;
            let body = serde_json::to_string(&episode)?;
            tx.execute(
                "INSERT INTO episodes (project, at_ms, kind, actor, session, subject, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    slug,
                    sql_int(episode.at_ms),
                    episode.kind.as_str(),
                    episode.actor.as_str(),
                    episode.session,
                    episode.subject,
                    body,
                ],
            )?;
            let id = tx.last_insert_rowid();
            let cutoff = sql_int(episode.at_ms.saturating_sub(EPISODE_KEEP_MS));
            tx.execute(
                "DELETE FROM episodes WHERE project = ?1 AND at_ms < ?2",
                params![slug, cutoff],
            )?;
            tx.execute(
                "DELETE FROM episodes WHERE project = ?1 AND id NOT IN (
                   SELECT id FROM episodes WHERE project = ?1
                   ORDER BY at_ms DESC, id DESC LIMIT ?2)",
                params![slug, sql_int(EPISODE_BACKSTOP as u64)],
            )?;
            tx.commit()?;
            Ok(id)
        })?;
        Ok(id)
    }

    /// The project's episodes at or after `since_ms` of these kinds (all
    /// kinds when `kinds` is empty), newest first, at most `limit`.
    pub fn episodes_since(
        &self,
        slug: &str,
        since_ms: u64,
        kinds: &[EpisodeKind],
        limit: usize,
    ) -> Vec<Episode> {
        self.read_or_empty(slug, |conn| {
            let rows = read_episodes(
                conn,
                "SELECT id, body FROM episodes WHERE project = ?1 AND at_ms >= ?2
                 ORDER BY at_ms DESC, id DESC",
                params![slug, sql_int(since_ms)],
            )?;
            Ok(rows
                .into_iter()
                .filter(|e| kinds.is_empty() || kinds.contains(&e.kind))
                .take(limit)
                .collect())
        })
    }

    /// The episodes with these ids that are still kept, oldest first.
    pub fn episodes_by_id(&self, slug: &str, ids: &[i64]) -> Vec<Episode> {
        self.read_or_empty(slug, |conn| {
            let mut out = Vec::new();
            for chunk in ids.chunks(IN_CHUNK) {
                let sql = format!(
                    "SELECT id, body FROM episodes WHERE project = ?1 AND id IN ({})",
                    placeholders(chunk.len())
                );
                let values = std::iter::once(Sql::Text(slug.to_string()))
                    .chain(chunk.iter().map(|&id| Sql::Integer(id)));
                out.extend(read_episodes(conn, &sql, params_from_iter(values))?);
            }
            out.sort_by_key(|e| (e.at_ms, e.id));
            out.dedup_by_key(|e| e.id);
            Ok(out)
        })
    }

    /// The prompts the developer typed themselves at or after `since_ms`,
    /// newest first, at most `limit`. Only rows whose author is `typed`:
    /// prompts another session, doppel or raum sent, prompts nobody could
    /// vouch for (`unknown`), and prompts journalled before authors were
    /// recorded are never read here, whatever their text says.
    pub fn typed_prompts_since(
        &self,
        slug: &str,
        since_ms: u64,
        limit: usize,
    ) -> Vec<JournalEntry> {
        self.read_or_empty(slug, |conn| {
            let entries = read_journal_rows(
                conn,
                "SELECT body FROM journal WHERE project = ?1 AND author = 'typed' AND at_ms >= ?2
                 ORDER BY id DESC LIMIT ?3",
                params![slug, sql_int(since_ms), sql_int(limit as u64)],
            )?;
            // The column and the body agree unless a row was edited by
            // hand: the body decides, so such a row is left out.
            Ok(entries
                .into_iter()
                .filter(|e| e.kind == JournalKind::Prompt && e.author == Some(PromptAuthor::Typed))
                .collect())
        })
    }

    /// The journal entries with these seqs that are still kept, oldest
    /// first: what a lesson cites, for showing it.
    pub fn journal_by_seq(&self, slug: &str, seqs: &[u64]) -> Vec<JournalEntry> {
        self.read_or_empty(slug, |conn| {
            let mut out = Vec::new();
            for chunk in seqs.chunks(IN_CHUNK) {
                let sql = format!(
                    "SELECT body FROM journal WHERE project = ?1 AND seq IN ({}) ORDER BY id",
                    placeholders(chunk.len())
                );
                let values = std::iter::once(Sql::Text(slug.to_string()))
                    .chain(chunk.iter().map(|&seq| Sql::Integer(sql_int(seq))));
                out.extend(read_journal_rows(conn, &sql, params_from_iter(values))?);
            }
            out.sort_by_key(|e| e.seq);
            Ok(out)
        })
    }
}

/// The episode as it may be written: every text redacted, then clipped.
fn scrubbed(episode: &Episode) -> Episode {
    let short = |s: &Option<String>| {
        s.as_deref()
            .map(|s| clip(&redact_text(s), FIELD_MAX))
            .filter(|s| !s.is_empty())
    };
    Episode {
        session: short(&episode.session),
        subject: short(&episode.subject),
        category: short(&episode.category),
        verdict: short(&episode.verdict),
        text: clip(&redact_text(&episode.text), EPISODE_TEXT_MAX),
        ..episode.clone()
    }
}

fn placeholders(n: usize) -> String {
    (0..n)
        .map(|i| format!("?{}", i + 2))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Rows of `(id, body)` as episodes; a body that is not text or does not
/// parse is skipped.
fn read_episodes(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Episode>, DbError> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(params, |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get_ref(1)?.as_str().ok().map(str::to_owned),
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let total = rows.len();
    let episodes: Vec<Episode> = rows
        .into_iter()
        .filter_map(|(id, body)| {
            let mut episode: Episode = serde_json::from_str(body.as_deref()?).ok()?;
            episode.id = id;
            Some(episode)
        })
        .collect();
    if episodes.len() < total {
        warn!(
            skipped = total - episodes.len(),
            "doppel: episodes that did not parse were skipped"
        );
    }
    Ok(episodes)
}

/// Journal bodies as entries; a body that is not text or does not parse is
/// skipped.
fn read_journal_rows(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<JournalEntry>, DbError> {
    let mut stmt = conn.prepare(sql)?;
    let bodies = stmt
        .query_map(params, |r| {
            Ok(r.get_ref(0)?.as_str().ok().map(str::to_owned))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(bodies
        .iter()
        .flatten()
        .filter_map(|b| serde_json::from_str(b).ok())
        .collect())
}
