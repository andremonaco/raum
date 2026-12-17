//! doppel's persistent state: one SQLite database, `state/doppel/doppel.db`,
//! shared by every project.
//!
//! * `ledger` — a project's [`Ledger`] as a JSON document, minus its items
//!   and run history. Those are rows in `ledger_items` and `ledger_runs`, so a
//!   save writes only the rows that changed and trimming the run history
//!   deletes rows instead of rewriting the rest.
//! * `journal`, `thread` — append-only rows. The journal is trimmed once it
//!   outgrows its window; of the thread only the activity lines (events)
//!   are, so the developer's messages and doppel's are all kept. Those two
//!   are searchable by their words through `thread_fts` (FTS5, kept by
//!   triggers, holding only redacted text).
//! * `legacy_import` — projects whose old JSON files have been looked for.
//! * `quarantine` — ledgers that no longer parsed, kept for salvage.
//! * `message_effects` — what each chat message changed, keyed by the
//!   developer's message and the effect's place in the turn
//!   ([`DoppelStore::commit_turn`]). Kept apart from the thread, so trimming
//!   thread rows never loses one.
//! * `duties` — what doppel owes, one row per duty (`store/duties.rs`).
//! * `episodes` — what the developer clicked, and what doppel or an agent did
//!   on its own, kept by age for learning (`store/learning.rs`).
//! * `runtime_state`, `runtime_gaps` — app-wide: when doppel was last
//!   alive, and the spans it did not run (`store/runtime.rs`).
//! * `removed_projects` — projects removed from raum, by canonical root. Their
//!   data stays; the next registration of the same root adopts it under its
//!   new slug, and the old slug is retired: writes to it are refused.
//!
//! Every row keeps the whole record as JSON in `body`; the other columns are
//! an index over it, so a field added to a model type needs no migration.
//! Schema changes are numbered `MIGRATIONS` tracked in `PRAGMA user_version`;
//! `PRAGMA application_id` marks the numbering (see `migrate`).
//!
//! Thread text is redacted before it is written ([`ThreadMessage::scrub`]).
//! The journal keeps what the developer typed to their agents for
//! [`TYPED_PROMPT_KEEP_MS`] (up to [`TYPED_PROMPTS_MAX`]) whatever watches
//! report meanwhile; everything else shares [`JOURNAL_KEEP`].
//!
//! Per-run scratch directories stay plain directories under
//! `state/doppel/<slug>/`. A project that still has the older `ledger.json` /
//! `journal.jsonl` / `thread.jsonl` files there is imported in one
//! transaction the first time it is used, and the files are renamed to
//! `*.imported`.
//!
//! A database SQLite reports as corrupt is renamed to `doppel.db.bad-<unix_ms>`
//! and a fresh one started, the same contract the TOML stores follow. Nothing
//! is deleted.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::types::{ToSql, Value as Sql};
use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tracing::{info, warn};

use super::effects::{Effect, EffectState, MessageEffect, SaidVerdict};
use super::model::{
    DoppelItem, IngestState, JournalEntry, Ledger, RunRecord, ThreadMessage, ThreadRole, answerable,
};
use crate::store::StoreError;

pub mod delegation;
mod duties;
mod learning;
mod logs;
pub mod outcome;
mod runtime;
mod workflow;
pub use duties::DutyFilter;
pub use logs::{LOG_SIGNATURE_KEEP_MS, LOG_WINDOW_KEEP_MS};

/// Journal entries kept. An observer run reads far fewer; the rest is
/// headroom for a long quiet stretch between runs.
pub const JOURNAL_KEEP: usize = 400;
/// Activity lines (thread rows of role `event`) kept. The developer's
/// messages and doppel's are never trimmed by count.
pub const EVENT_KEEP: usize = 300;
/// Trim when the journal (or the thread's events) has grown this far past
/// its keep.
const JOURNAL_SLACK: usize = 200;
/// Prompts the developer typed stay in the journal this long, however much
/// else is journalled meanwhile: reflection and learning read them.
pub const TYPED_PROMPT_KEEP_MS: u64 = 120 * 24 * 60 * 60 * 1000;
/// At most this many typed prompts are kept per project.
pub const TYPED_PROMPTS_MAX: usize = 3000;

/// The database file inside the store root.
pub const DB_FILE: &str = "doppel.db";
/// How long a statement waits for another connection's write lock.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const LEGACY_LEDGER: &str = "ledger.json";
const LEGACY_JOURNAL: &str = "journal.jsonl";
const LEGACY_THREAD: &str = "thread.jsonl";

/// Tables holding per-project rows; `forget` clears a project from each.
const PROJECT_TABLES: &[&str] = &[
    "ledger",
    "ledger_items",
    "ledger_runs",
    "journal",
    "thread",
    "legacy_import",
    "quarantine",
    "message_effects",
    "duties",
    "episodes",
    "log_windows",
    "log_signatures",
    "attempts",
    "attempt_sources",
    "action_receipts",
];

fn project_tables() -> impl Iterator<Item = &'static &'static str> {
    PROJECT_TABLES
        .iter()
        .chain(workflow::TABLES)
        .chain(outcome::TABLES)
}

/// Tables holding a project's doppel data. The `legacy_import` marker is not
/// data: any use of a slug writes it.
const DATA_TABLES: &[&str] = &[
    "ledger",
    "ledger_items",
    "ledger_runs",
    "journal",
    "thread",
    "quarantine",
    "message_effects",
    "duties",
    "episodes",
    "log_windows",
    "log_signatures",
    "attempts",
    "attempt_sources",
    "action_receipts",
];

fn data_tables() -> impl Iterator<Item = &'static &'static str> {
    DATA_TABLES
        .iter()
        .chain(workflow::TABLES)
        .chain(outcome::TABLES)
}

/// Schema migrations, in order; `PRAGMA user_version` counts those applied.
/// Append only — never edit one that has shipped.
const MIGRATIONS: &[&str] = &[
    // 1: initial schema.
    "CREATE TABLE ledger (
        project TEXT PRIMARY KEY,
        body TEXT NOT NULL
     ) WITHOUT ROWID;
     CREATE TABLE ledger_items (
        project TEXT NOT NULL,
        ord INTEGER NOT NULL,
        id TEXT NOT NULL,
        status TEXT NOT NULL,
        kind TEXT NOT NULL,
        watch TEXT,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        body TEXT NOT NULL,
        PRIMARY KEY (project, ord)
     ) WITHOUT ROWID;
     CREATE INDEX ledger_items_by_id ON ledger_items (project, id);
     CREATE TABLE ledger_runs (
        project TEXT NOT NULL,
        ord INTEGER NOT NULL,
        at_ms INTEGER NOT NULL,
        outcome TEXT NOT NULL,
        cost_usd REAL,
        input_tokens INTEGER NOT NULL,
        output_tokens INTEGER NOT NULL,
        body TEXT NOT NULL,
        PRIMARY KEY (project, ord)
     ) WITHOUT ROWID;
     CREATE TABLE journal (
        id INTEGER PRIMARY KEY,
        project TEXT NOT NULL,
        seq INTEGER NOT NULL,
        at_ms INTEGER NOT NULL,
        kind TEXT NOT NULL,
        session TEXT NOT NULL,
        key TEXT,
        body TEXT NOT NULL
     );
     CREATE INDEX journal_by_project ON journal (project, seq);
     CREATE TABLE thread (
        id INTEGER PRIMARY KEY,
        project TEXT NOT NULL,
        seq INTEGER NOT NULL,
        at_ms INTEGER NOT NULL,
        role TEXT NOT NULL,
        item_id TEXT,
        body TEXT NOT NULL
     );
     CREATE INDEX thread_by_project ON thread (project, seq);
     CREATE TABLE legacy_import (
        project TEXT PRIMARY KEY,
        at_ms INTEGER NOT NULL
     ) WITHOUT ROWID;
     CREATE TABLE quarantine (
        id INTEGER PRIMARY KEY,
        project TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        reason TEXT NOT NULL,
        body TEXT NOT NULL
     );",
    // 2: projects removed from raum, waiting for the same root to be added
    // again. `retired` once their data was adopted.
    "CREATE TABLE removed_projects (
        slug TEXT PRIMARY KEY,
        root TEXT NOT NULL,
        removed_at_ms INTEGER NOT NULL,
        retired INTEGER NOT NULL DEFAULT 0
     ) WITHOUT ROWID;
     CREATE INDEX removed_projects_by_root ON removed_projects (root, removed_at_ms);",
    // 3: everything since the released schema: reply binding, run ids and
    // prompt authors (their columns are `COLUMNS_ADDED_AT_3`), what each chat
    // message changed (`commit_turn`), what doppel owes (`store/duties.rs`),
    // the chat transcript's reads and its full-text index, what the
    // developer clicked and what doppel or an agent did on its own
    // (`store/learning.rs`), log targets' windows and signatures (counts,
    // and per signature at most three redacted samples, never a raw line),
    // and when doppel was not running (`store/runtime.rs`, app-wide).
    //
    // Every statement is `IF NOT EXISTS`: a database written while this
    // migration was still seven (numbered 3 to 9) reaches the same schema
    // by running it again (`migrate`).
    //
    // Duties: `body` holds the whole record as JSON; the other columns index
    // it and are rewritten from it on every write. Episodes are cited by id
    // by lessons; typed prompts are cited by journal seq,
    // messages to doppel by thread seq.
    //
    // No JSON is read in the search triggers: every JSON read is behind
    // `typeof(body) = 'text' AND json_valid(body)` inside a CASE (evaluated
    // lazily, unlike AND in a WHERE clause), so a body that does not parse is
    // skipped, never an error and never indexed. The rows already stored are
    // indexed by `fill_thread_fts`.
    "CREATE INDEX IF NOT EXISTS thread_by_run ON thread (project, run_id)
        WHERE run_id IS NOT NULL;
     CREATE INDEX IF NOT EXISTS journal_by_author ON journal (project, author, id);
     CREATE TABLE IF NOT EXISTS message_effects (
        id INTEGER PRIMARY KEY,
        project TEXT NOT NULL,
        message_seq INTEGER NOT NULL,
        ord INTEGER NOT NULL,
        kind TEXT NOT NULL,
        state TEXT NOT NULL,
        receipt_seq INTEGER,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        pending_write INTEGER NOT NULL DEFAULT 0,  -- 1 while a config write outside SQLite is owed
        body TEXT NOT NULL,
        UNIQUE (project, message_seq, ord)
     );
     CREATE INDEX IF NOT EXISTS message_effects_by_receipt
        ON message_effects (project, receipt_seq);
     CREATE INDEX IF NOT EXISTS message_effects_pending
        ON message_effects (project) WHERE pending_write = 1;
     CREATE TABLE IF NOT EXISTS duties (
        project TEXT NOT NULL,
        id TEXT NOT NULL,
        kind TEXT NOT NULL,
        subject TEXT NOT NULL,
        state TEXT NOT NULL,
        next_actor TEXT NOT NULL,
        due_ms INTEGER,
        retry_at_ms INTEGER,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        body TEXT NOT NULL,
        PRIMARY KEY (project, id)
     ) WITHOUT ROWID;
     CREATE INDEX IF NOT EXISTS duties_by_subject
        ON duties (project, kind, subject, created_at_ms);
     CREATE INDEX IF NOT EXISTS duties_by_update ON duties (project, updated_at_ms);
     CREATE UNIQUE INDEX IF NOT EXISTS duties_live ON duties (project, kind, subject)
        WHERE state IN ('open', 'waiting', 'blocked');
     CREATE INDEX IF NOT EXISTS thread_by_role ON thread (project, role, seq);
     CREATE INDEX IF NOT EXISTS thread_by_reply ON thread (project, reply_to)
        WHERE reply_to IS NOT NULL;
     CREATE INDEX IF NOT EXISTS message_effects_by_kind
        ON message_effects (project, kind, created_at_ms);
     CREATE VIRTUAL TABLE IF NOT EXISTS thread_fts USING fts5(
        text, content = '', contentless_delete = 1, tokenize = 'unicode61 remove_diacritics 2'
     );
     CREATE TRIGGER IF NOT EXISTS thread_fts_insert AFTER INSERT ON thread
        WHEN new.role IN ('user', 'doppel')
         AND (CASE WHEN typeof(new.body) = 'text' AND json_valid(new.body)
                   THEN json_type(new.body, '$.text') END) = 'text'
        BEGIN
          INSERT INTO thread_fts (rowid, text)
            SELECT new.id, json_extract(new.body, '$.text')
            WHERE json_extract(new.body, '$.text') <> '';
        END;
     CREATE TRIGGER IF NOT EXISTS thread_fts_delete AFTER DELETE ON thread
        WHEN old.role IN ('user', 'doppel')
        BEGIN DELETE FROM thread_fts WHERE rowid = old.id; END;
     CREATE TRIGGER IF NOT EXISTS thread_fts_update AFTER UPDATE OF body ON thread
        WHEN old.role IN ('user', 'doppel') OR new.role IN ('user', 'doppel')
        BEGIN
          DELETE FROM thread_fts WHERE rowid = old.id;
          INSERT INTO thread_fts (rowid, text)
            SELECT new.id, json_extract(new.body, '$.text')
            WHERE new.role IN ('user', 'doppel')
              AND (CASE WHEN typeof(new.body) = 'text' AND json_valid(new.body)
                        THEN json_type(new.body, '$.text') END) = 'text'
              AND (CASE WHEN typeof(new.body) = 'text' AND json_valid(new.body)
                        THEN json_extract(new.body, '$.text') END) <> '';
        END;
     CREATE TABLE IF NOT EXISTS episodes (
        id INTEGER PRIMARY KEY,
        project TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        kind TEXT NOT NULL,
        actor TEXT NOT NULL,
        session TEXT,
        subject TEXT,
        body TEXT NOT NULL
     );
     CREATE INDEX IF NOT EXISTS episodes_by_project ON episodes (project, at_ms);
     CREATE INDEX IF NOT EXISTS episodes_by_subject ON episodes (project, subject);
     CREATE TABLE IF NOT EXISTS log_windows (
        project TEXT NOT NULL,
        target TEXT NOT NULL,
        start_ms INTEGER NOT NULL,
        end_ms INTEGER NOT NULL,
        lines_read INTEGER NOT NULL,
        error_lines INTEGER NOT NULL,
        body TEXT NOT NULL,
        PRIMARY KEY (project, target, start_ms)
     ) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS log_signatures (
        project TEXT NOT NULL,
        target TEXT NOT NULL,
        id TEXT NOT NULL,
        first_seen_ms INTEGER NOT NULL,
        last_seen_ms INTEGER NOT NULL,
        body TEXT NOT NULL,
        PRIMARY KEY (project, target, id)
     ) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS runtime_state (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
     ) WITHOUT ROWID;
     CREATE TABLE IF NOT EXISTS runtime_gaps (
        id INTEGER PRIMARY KEY,
        from_ms INTEGER NOT NULL,
        to_ms INTEGER NOT NULL,
        clean INTEGER NOT NULL,
        body TEXT NOT NULL
     );
     CREATE INDEX IF NOT EXISTS runtime_gaps_by_end ON runtime_gaps (to_ms);",
    // 4: one effort shared by every source that asks for the same action
    // (`store/delegation.rs`): attempts keyed by project, subject, action
    // and target revision, with at most one active per key; the sources
    // linked to each; and what each did, once per deduplication key. Every
    // `body` holds the whole record as JSON; the other columns index it.
    // Attempt ids are never reused (`AUTOINCREMENT`): receipts' keys name
    // their attempt by it.
    "CREATE TABLE IF NOT EXISTS attempts (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        project TEXT NOT NULL,
        repository TEXT NOT NULL,
        subject TEXT NOT NULL,
        action TEXT NOT NULL,
        target_rev TEXT NOT NULL,
        generation INTEGER NOT NULL,
        state TEXT NOT NULL,
        held INTEGER NOT NULL DEFAULT 0,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        body TEXT NOT NULL
     );
     CREATE UNIQUE INDEX IF NOT EXISTS attempts_active
        ON attempts (project, subject, action, target_rev)
        WHERE state IN ('reserved', 'running', 'uncertain');
     CREATE UNIQUE INDEX IF NOT EXISTS attempts_generation
        ON attempts (project, subject, action, target_rev, generation);
     CREATE INDEX IF NOT EXISTS attempts_by_state ON attempts (project, state, updated_at_ms);
     CREATE INDEX IF NOT EXISTS attempts_held ON attempts (project, subject, action)
        WHERE held = 1;
     CREATE TABLE IF NOT EXISTS attempt_sources (
        id INTEGER PRIMARY KEY,
        project TEXT NOT NULL,
        attempt_id INTEGER NOT NULL,
        reference TEXT NOT NULL,
        state TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        body TEXT NOT NULL,
        UNIQUE (attempt_id, reference)
     );
     CREATE INDEX IF NOT EXISTS attempt_sources_by_reference
        ON attempt_sources (project, reference);
     CREATE TABLE IF NOT EXISTS action_receipts (
        id INTEGER PRIMARY KEY,
        project TEXT NOT NULL,
        attempt_id INTEGER NOT NULL,
        dedup_key TEXT NOT NULL,
        effect TEXT NOT NULL,
        at_ms INTEGER NOT NULL,
        cost_micros INTEGER,
        body TEXT NOT NULL
     );
     CREATE INDEX IF NOT EXISTS action_receipts_by_attempt
        ON action_receipts (project, attempt_id);
     CREATE INDEX IF NOT EXISTS action_receipts_by_time ON action_receipts (project, at_ms);
     CREATE UNIQUE INDEX IF NOT EXISTS action_receipts_dedup
        ON action_receipts (project, dedup_key);",
    workflow::MIGRATION,
    outcome::MIGRATION,
];

/// The schema raum shipped: migrations 1 and 2. A database above it without
/// [`SCHEMA_MARK`] was written while migration 3 was still seven, numbered 3
/// to 9; `migrate` runs migration 3 on it again.
const RELEASED_VERSION: usize = 2;

/// Migration 3, after which the rows already stored are upgraded once in the
/// same transaction: thread text redacted ([`upgrade_rows`]), then the
/// developer's and doppel's messages indexed for search
/// ([`fill_thread_fts`]).
const UPGRADE_AT: usize = 3;

/// The columns migration 3 adds to tables raum shipped, as `(table, column,
/// type)`. SQLite has no `ADD COLUMN IF NOT EXISTS`, so each is added only
/// where it is missing.
const COLUMNS_ADDED_AT_3: &[(&str, &str, &str)] = &[
    ("thread", "reply_to", "INTEGER"),
    ("thread", "reply_certainty", "TEXT"),
    ("thread", "run_id", "TEXT"),
    ("thread", "scope", "TEXT NOT NULL DEFAULT 'project'"),
    ("thread", "ingest", "TEXT"),
    ("journal", "author", "TEXT"),
];

/// `PRAGMA application_id` of a database migrated to 3 or later by this
/// numbering, so one written under the old numbering, with the same
/// `user_version`, is told apart.
const SCHEMA_MARK: i32 = 0x646f_7070;

/// Cheap to clone; clones share one connection.
#[derive(Debug, Clone)]
pub struct DoppelStore {
    root: PathBuf,
    shared: Arc<Shared>,
}

#[derive(Debug, Default)]
struct Shared {
    db: Mutex<Db>,
    /// Projects whose ledger could not be read on the last load. Saving over
    /// them is refused until a load succeeds again: the caller holds a
    /// stand-in, and writing it back would replace the real ledger.
    unreadable: Mutex<HashSet<String>>,
}

#[derive(Debug, Default)]
struct Db {
    /// Opened on first use, dropped when the file turns out to be corrupt.
    conn: Option<Connection>,
    /// Projects checked for legacy files since `conn` was opened.
    checked: HashSet<String>,
}

/// One row a chat turn posts. `ords`: the effects it reports (they get its
/// seq as their `receipt_seq`); empty for a plain row ("New: …" rows, a
/// learned-mute notice, the reply).
#[derive(Debug, Clone, PartialEq)]
pub struct ReceiptRow {
    pub message: ThreadMessage,
    pub ords: Vec<u32>,
}

/// Everything a chat turn writes to the database, in one transaction.
#[derive(Debug)]
pub struct TurnWrite<'a> {
    /// The developer's message; with each effect's `ord`, the key.
    pub message_seq: u64,
    /// The ledger as the turn changed it; `None` when unchanged.
    pub ledger: Option<&'a Ledger>,
    /// `ord` 0.. in turn order.
    pub effects: Vec<MessageEffect>,
    /// In posting order: the receipt, "New:" rows, the reply.
    pub receipts: Vec<ReceiptRow>,
    /// The developer's message's new state, written in the same
    /// transaction. When set, the turn is written only while the message is
    /// still `pending` (`Already` otherwise), which also guards a turn that
    /// changed nothing.
    pub ingest: Option<IngestState>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TurnWritten {
    /// As written, with their seqs and links.
    Now {
        effects: Vec<MessageEffect>,
        receipts: Vec<ThreadMessage>,
    },
    /// This message already has effects: it was applied before. Nothing was
    /// written.
    Already,
}

#[derive(Debug, thiserror::Error)]
enum DbError {
    #[error("sqlite: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    /// SQLite opened the file but it cannot be used: `quick_check` failed,
    /// or its schema is not one a migration can build on.
    #[error("unusable database: {0}")]
    Unusable(String),
    #[error("{0}")]
    Refused(String),
}

impl DbError {
    /// Errors that mean the file itself is bad, as opposed to busy or
    /// unreachable: those get the database quarantined.
    fn is_corruption(&self) -> bool {
        match self {
            Self::Sql(e) => matches!(
                e.sqlite_error_code(),
                Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
            ),
            Self::Unusable(_) => true,
            Self::Io(_) | Self::Json(_) | Self::Refused(_) => false,
        }
    }
}

impl From<DbError> for StoreError {
    fn from(e: DbError) -> Self {
        match e {
            DbError::Io(e) => Self::Io(e),
            other => Self::Io(io::Error::other(other.to_string())),
        }
    }
}

impl DoppelStore {
    /// `root` is the doppel state dir (`paths::doppel_dir()` in production).
    /// Nothing is opened until the first read or write.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            shared: Arc::default(),
        }
    }

    /// Per-project directory for run scratch space. Slugs are already
    /// filesystem-safe; anything that is not is flattened so a hostile slug
    /// cannot escape the root.
    pub fn project_dir(&self, slug: &str) -> PathBuf {
        let safe: String = slug
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.root.join(if safe.is_empty() {
            "_".to_string()
        } else {
            safe
        })
    }

    fn db_path(&self) -> PathBuf {
        self.root.join(DB_FILE)
    }

    /// Missing → empty ledger. Unparsable → moved to the quarantine table,
    /// empty ledger returned. Unreadable (the database is busy or gone) →
    /// empty ledger returned and saving over it refused until a load works.
    pub fn load_ledger(&self, slug: &str) -> Ledger {
        self.try_load_ledger(slug).unwrap_or_default()
    }

    /// Read the ledger and surface I/O failures to callers that require
    /// current persisted state before taking an action.
    pub fn try_load_ledger(&self, slug: &str) -> Result<Ledger, StoreError> {
        let loaded = self.with_db(Some(slug), |conn| {
            let tx = conn.transaction()?;
            let Some(stored) = read_ledger(&tx, slug)? else {
                return Ok(Ledger::default());
            };
            match stored.assemble() {
                Ok(ledger) => Ok(ledger),
                Err(e) => match stored.assemble_lenient() {
                    // Only some item or run rows are unreadable (written by
                    // a newer build, say): those go, the ledger stays.
                    Ok((ledger, dropped)) if !dropped.is_empty() => {
                        quarantine_rows(&tx, slug, &dropped, &e)?;
                        tx.commit()?;
                        Ok(ledger)
                    }
                    _ => {
                        quarantine_ledger(&tx, slug, &stored, &e)?;
                        tx.commit()?;
                        Ok(Ledger::default())
                    }
                },
            }
        });
        let mut unreadable = self
            .shared
            .unreadable
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match loaded {
            Ok(ledger) => {
                unreadable.remove(slug);
                Ok(ledger)
            }
            Err(e) => {
                warn!(project = slug, error = %e, "doppel: ledger unreadable");
                unreadable.insert(slug.to_string());
                Err(e.into())
            }
        }
    }

    pub fn save_ledger(&self, slug: &str, ledger: &Ledger) -> Result<(), StoreError> {
        if self.is_unreadable(slug) {
            return Err(DbError::Refused(format!(
                "the doppel ledger of {slug} could not be read; not overwriting it"
            ))
            .into());
        }
        let rows = LedgerRows::split(ledger)?;
        self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            write_ledger(&tx, slug, &rows)?;
            tx.commit()?;
            Ok(())
        })?;
        Ok(())
    }

    /// Append one entry, assigning its sequence number. Returns the entry as
    /// written.
    pub fn append_journal(
        &self,
        slug: &str,
        mut entry: JournalEntry,
    ) -> Result<JournalEntry, StoreError> {
        self.with_db(Some(slug), |conn| {
            ensure_live(conn, slug)?;
            append_seq(conn, slug, JOURNAL_KEEP, &mut entry)
        })?;
        Ok(entry)
    }

    /// Whole journal, oldest first. Unparsable rows are skipped.
    pub fn read_journal(&self, slug: &str) -> Vec<JournalEntry> {
        self.read_or_empty(slug, |conn| read_seq(conn, slug, Range::All))
    }

    /// Entries with `seq > cursor`, oldest first.
    pub fn journal_since(&self, slug: &str, cursor: u64) -> Vec<JournalEntry> {
        self.read_or_empty(slug, |conn| read_seq(conn, slug, Range::After(cursor)))
    }

    /// The entries with these seqs that the journal still keeps, oldest
    /// first. Unparsable rows are skipped.
    pub fn journal_entries(&self, slug: &str, seqs: &[u64]) -> Vec<JournalEntry> {
        let Some(&first) = seqs.iter().min() else {
            return Vec::new();
        };
        self.journal_since(slug, first.saturating_sub(1))
            .into_iter()
            .filter(|e| seqs.contains(&e.seq))
            .collect()
    }

    /// Append one message to the project's conversation, assigning its
    /// sequence number. Returns the message as written.
    pub fn append_thread(
        &self,
        slug: &str,
        mut message: ThreadMessage,
    ) -> Result<ThreadMessage, StoreError> {
        self.with_db(Some(slug), |conn| {
            ensure_live(conn, slug)?;
            append_seq(conn, slug, EVENT_KEEP, &mut message)
        })?;
        Ok(message)
    }

    /// The newest `limit` messages, oldest first.
    pub fn read_thread(&self, slug: &str, limit: usize) -> Vec<ThreadMessage> {
        self.read_or_empty(slug, |conn| read_seq(conn, slug, Range::Newest(limit)))
    }

    /// The message `seq` of the project's conversation, while it is kept.
    pub fn thread_message(&self, slug: &str, seq: u64) -> Option<ThreadMessage> {
        let seq = i64::try_from(seq).ok()?;
        let body = self
            .with_db(Some(slug), |conn| {
                Ok(conn
                    .query_row(
                        "SELECT body FROM thread WHERE project = ?1 AND seq = ?2
                         ORDER BY id DESC LIMIT 1",
                        params![slug, seq],
                        |r| Ok(r.get_ref(0)?.as_str().ok().map(str::to_owned)),
                    )
                    .optional()?
                    .flatten())
            })
            .unwrap_or_else(|e| {
                warn!(project = slug, error = %e, "doppel: read failed");
                None
            })?;
        serde_json::from_str(&body).ok()
    }

    /// The rows that answer message `seq` (their `reply_to`), any role,
    /// oldest first. Unparsable rows are skipped.
    pub fn answers_to(&self, slug: &str, seq: u64) -> Vec<ThreadMessage> {
        let Ok(seq) = i64::try_from(seq) else {
            return Vec::new();
        };
        self.read_or_empty(slug, |conn| {
            let bodies: Vec<Option<String>> = conn
                .prepare_cached(
                    "SELECT body FROM thread WHERE project = ?1 AND reply_to = ?2 ORDER BY seq, id",
                )?
                .query_map(params![slug, seq], |r| {
                    Ok(r.get_ref(0)?.as_str().ok().map(str::to_owned))
                })?
                .collect::<Result<_, _>>()?;
            Ok(bodies
                .into_iter()
                .flatten()
                .filter_map(|b| serde_json::from_str(&b).ok())
                .collect())
        })
    }

    /// Up to `limit` messages before `before_seq`, any role, oldest first:
    /// a page of the chat.
    pub fn read_thread_before(
        &self,
        slug: &str,
        before_seq: u64,
        limit: usize,
    ) -> Vec<ThreadMessage> {
        self.read_or_empty(slug, |conn| {
            thread_rows(
                conn,
                "SELECT body FROM (SELECT id, body FROM thread WHERE project = ?1 AND seq < ?2
                   ORDER BY id DESC LIMIT ?3) ORDER BY id",
                params![slug, sql_int(before_seq), sql_int(limit as u64)],
            )
        })
    }

    /// Up to `limit` of the developer's and doppel's messages before
    /// `before_seq`, oldest first; no activity lines.
    pub fn read_conversation(
        &self,
        slug: &str,
        before_seq: u64,
        limit: usize,
    ) -> Vec<ThreadMessage> {
        self.read_or_empty(slug, |conn| {
            thread_rows(
                conn,
                "SELECT body FROM (SELECT id, body FROM thread
                   WHERE project = ?1 AND seq < ?2 AND role IN ('user', 'doppel')
                   ORDER BY id DESC LIMIT ?3) ORDER BY id",
                params![slug, sql_int(before_seq), sql_int(limit as u64)],
            )
        })
    }

    /// The newest `limit` messages of `role` written at or after
    /// `since_ms`, oldest first.
    pub fn read_by_role(
        &self,
        slug: &str,
        role: ThreadRole,
        since_ms: u64,
        limit: usize,
    ) -> Vec<ThreadMessage> {
        self.read_or_empty(slug, |conn| {
            thread_rows(
                conn,
                "SELECT body FROM (SELECT id, body FROM thread
                   WHERE project = ?1 AND role = ?2 AND at_ms >= ?3
                   ORDER BY id DESC LIMIT ?4) ORDER BY id",
                params![slug, label(&role), sql_int(since_ms), sql_int(limit as u64)],
            )
        })
    }

    /// The newest message about card `item_id` that the developer can
    /// answer (doppel's, or an event about it).
    pub fn latest_for_item(&self, slug: &str, item_id: &str) -> Option<ThreadMessage> {
        self.read_or_empty(slug, |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT body FROM thread WHERE project = ?1 AND item_id = ?2
                   AND role IN ('doppel', 'event') ORDER BY id DESC",
            )?;
            let mut rows = stmt.query(params![slug, item_id])?;
            while let Some(row) = rows.next()? {
                let Ok(body) = row.get_ref(0)?.as_str() else {
                    continue;
                };
                if let Ok(m) = serde_json::from_str::<ThreadMessage>(body)
                    && answerable(&m)
                {
                    return Ok(vec![m]);
                }
            }
            Ok(Vec::new())
        })
        .pop()
    }

    /// What `message` is paired with in the conversation: the row it
    /// answers, or else the first of doppel's rows answering it.
    pub fn reply_partner(&self, slug: &str, message: &ThreadMessage) -> Option<ThreadMessage> {
        message
            .reply_to
            .and_then(|seq| self.thread_message(slug, seq))
            .or_else(|| {
                self.answers_to(slug, message.seq)
                    .into_iter()
                    .find(|m| m.role == ThreadRole::Doppel)
            })
    }

    /// The developer's and doppel's messages matching the FTS5 `query`, of
    /// this project and those written to every project, best first, each
    /// with its project. A query FTS5 cannot read finds nothing.
    pub fn search_thread(
        &self,
        slug: &str,
        query: &str,
        limit: usize,
    ) -> Vec<(String, ThreadMessage)> {
        self.read_or_empty(slug, |conn| {
            let rows: Vec<(String, Option<String>)> = conn
                .prepare_cached(
                    "SELECT t.project, t.body FROM thread_fts JOIN thread t ON t.id = thread_fts.rowid
                     WHERE thread_fts MATCH ?2 AND (t.project = ?1 OR t.scope = 'all')
                     ORDER BY bm25(thread_fts) LIMIT ?3",
                )?
                .query_map(params![slug, query, sql_int(limit as u64)], |r| {
                    Ok((r.get(0)?, r.get_ref(1)?.as_str().ok().map(str::to_owned)))
                })?
                .collect::<Result<_, _>>()?;
            Ok(rows
                .into_iter()
                .filter_map(|(project, body)| Some((project, serde_json::from_str(&body?).ok()?)))
                .collect())
        })
    }

    /// Set how far raum got with the developer's message `seq`: its column,
    /// and its body when that is JSON (a body that is not is left as it is).
    pub fn set_ingest(&self, slug: &str, seq: u64, state: IngestState) -> Result<(), StoreError> {
        self.with_db(Some(slug), |conn| {
            ensure_live(conn, slug)?;
            set_ingest_on(conn, slug, seq, state, None)?;
            Ok(())
        })?;
        Ok(())
    }

    /// The developer's messages, in every project, that are not finished
    /// (`pending` or `answering`): resumed when raum starts.
    pub fn unfinished_messages_all(&self) -> Vec<(String, ThreadMessage)> {
        self.with_db(None, |conn| {
            let rows: Vec<(String, Option<String>)> = conn
                .prepare(
                    "SELECT project, body FROM thread WHERE ingest IN ('pending', 'answering')
                     ORDER BY id",
                )?
                .query_map([], |r| {
                    Ok((r.get(0)?, r.get_ref(1)?.as_str().ok().map(str::to_owned)))
                })?
                .collect::<Result<_, _>>()?;
            Ok(rows
                .into_iter()
                .filter_map(|(project, body)| Some((project, serde_json::from_str(&body?).ok()?)))
                .collect())
        })
        .unwrap_or_else(|e| {
            warn!(error = %e, "doppel: read failed");
            Vec::new()
        })
    }

    /// Write one chat turn: the ledger as it changed, the rows it posts and
    /// the effects of the developer's message, each effect linked to the row
    /// that reports it — all in one transaction, so a restart can never
    /// leave a change without its receipt, a receipt without its change, or
    /// apply a message twice. `Already` when the message has effects from
    /// before; a duplicate key fails the whole write.
    pub fn commit_turn(&self, slug: &str, w: TurnWrite<'_>) -> Result<TurnWritten, StoreError> {
        if w.ledger.is_some() && self.is_unreadable(slug) {
            return Err(DbError::Refused(format!(
                "the doppel ledger of {slug} could not be read; not overwriting it"
            ))
            .into());
        }
        let ledger = w.ledger.map(LedgerRows::split).transpose()?;
        let seq = i64::try_from(w.message_seq).unwrap_or(i64::MAX);
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let applied: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM message_effects
                   WHERE project = ?1 AND message_seq = ?2)",
                params![slug, seq],
                |r| r.get(0),
            )?;
            if applied || (w.ingest.is_some() && !is_pending(&tx, slug, w.message_seq)?) {
                return Ok(TurnWritten::Already);
            }
            if let Some(rows) = &ledger {
                write_ledger(&tx, slug, rows)?;
            }
            let mut effects = w.effects.clone();
            let mut receipts = Vec::with_capacity(w.receipts.len());
            for row in &w.receipts {
                let mut message = row.message.clone();
                append_seq_tx(&tx, slug, EVENT_KEEP, &mut message)?;
                for e in effects.iter_mut().filter(|e| row.ords.contains(&e.ord)) {
                    e.receipt_seq = Some(message.seq);
                }
                receipts.push(message);
            }
            for e in &mut effects {
                e.message_seq = w.message_seq;
                e.id = insert_effect(&tx, slug, e)?;
            }
            if let Some(state) = w.ingest {
                set_ingest_on(&tx, slug, w.message_seq, state, None)?;
            }
            tx.commit()?;
            Ok(TurnWritten::Now { effects, receipts })
        })?)
    }

    /// A config write owed by an effect finished. `failed = None`: its flag is
    /// cleared. `Some((note, receipt))`: in one transaction the effect becomes
    /// `Failed` with `note`, its flag is cleared, and the row that reported
    /// it (its `receipt_seq`) is rewritten with `receipt` — the same seq, so
    /// it is corrected in place and never posted twice. Nothing happens when
    /// the flag is already clear.
    pub fn settle_write(
        &self,
        slug: &str,
        message_seq: u64,
        ord: u32,
        failed: Option<(String, ThreadMessage)>,
    ) -> Result<(), StoreError> {
        let outcome = failed.map(|(note, receipt)| (Some(EffectState::Failed), note, receipt));
        self.settle_with(slug, message_seq, ord, outcome)
    }

    /// A config write that settled only some of the places it names: its
    /// flag is cleared, its state kept, `note` says which it left alone, and
    /// the row that reported it is rewritten with `receipt` in place, in one
    /// transaction.
    pub fn settle_write_partly(
        &self,
        slug: &str,
        message_seq: u64,
        ord: u32,
        note: String,
        receipt: ThreadMessage,
    ) -> Result<(), StoreError> {
        self.settle_with(slug, message_seq, ord, Some((None, note, receipt)))
    }

    /// [`Self::settle_write`]: `outcome` is the state to set (`None`: keep
    /// it), the note and the corrected receipt.
    fn settle_with(
        &self,
        slug: &str,
        message_seq: u64,
        ord: u32,
        outcome: Option<(Option<EffectState>, String, ThreadMessage)>,
    ) -> Result<(), StoreError> {
        let seq = i64::try_from(message_seq).unwrap_or(i64::MAX);
        let now = i64::try_from(now_ms()).unwrap_or(i64::MAX);
        self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let row: Option<(i64, Option<String>)> = tx
                .query_row(
                    "SELECT id, body FROM message_effects
                     WHERE project = ?1 AND message_seq = ?2 AND ord = ?3 AND pending_write = 1",
                    params![slug, seq, ord],
                    |r| Ok((r.get(0)?, r.get_ref(1)?.as_str().ok().map(str::to_owned))),
                )
                .optional()?;
            let Some((id, body)) = row else {
                return Ok(());
            };
            let mut effect = body.and_then(|b| serde_json::from_str::<MessageEffect>(&b).ok());
            if let Some(e) = &mut effect {
                e.pending_write = false;
                e.updated_at_ms = u64::try_from(now).unwrap_or_default();
                if let Some((state, note, _)) = &outcome {
                    if let Some(state) = state {
                        e.state = *state;
                    }
                    e.note = Some(note.clone());
                }
            }
            match &effect {
                Some(e) => {
                    tx.execute(
                        "UPDATE message_effects
                         SET state = ?2, pending_write = 0, updated_at_ms = ?3, body = ?4
                         WHERE id = ?1",
                        params![id, label(&e.state), now, serde_json::to_string(e)?],
                    )?;
                }
                // A body that does not read: only the columns can be set.
                None => {
                    tx.execute(
                        "UPDATE message_effects SET pending_write = 0, updated_at_ms = ?2
                         WHERE id = ?1",
                        params![id, now],
                    )?;
                    if let Some((Some(state), _, _)) = &outcome {
                        tx.execute(
                            "UPDATE message_effects SET state = ?2 WHERE id = ?1",
                            params![id, label(state)],
                        )?;
                    }
                }
            }
            let receipt_seq = effect.as_ref().and_then(|e| e.receipt_seq);
            if let (Some((_, _, receipt)), Some(receipt_seq)) = (&outcome, receipt_seq) {
                let mut receipt = receipt.clone();
                receipt.seq = receipt_seq;
                receipt.scrub();
                rewrite_seq(&tx, slug, &receipt)?;
            }
            tx.commit()?;
            Ok(())
        })?;
        Ok(())
    }

    /// Every effect that still owes a config write, in every project.
    pub fn pending_writes_all(&self) -> Vec<(String, MessageEffect)> {
        self.with_db(None, |conn| {
            let rows: Vec<(String, i64, Option<String>)> = conn
                .prepare(
                    "SELECT project, id, body FROM message_effects WHERE pending_write = 1
                     ORDER BY id",
                )?
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get_ref(2)?.as_str().ok().map(str::to_owned),
                    ))
                })?
                .collect::<Result<_, _>>()?;
            Ok(rows
                .into_iter()
                .filter_map(|(project, id, body)| {
                    let effect = decode_effect(id, body);
                    if effect.is_none() {
                        warn!(project, "doppel: skipped an unreadable effect");
                    }
                    Some((project, effect?))
                })
                .collect())
        })
        .unwrap_or_else(|e| {
            warn!(error = %e, "doppel: read failed");
            Vec::new()
        })
    }

    /// The effects of the developer's message `message_seq`, in turn order.
    pub fn effects_for(&self, slug: &str, message_seq: u64) -> Vec<MessageEffect> {
        self.read_or_empty(slug, |conn| {
            effect_rows(
                conn,
                "SELECT id, body FROM message_effects WHERE project = ?1 AND message_seq = ?2
                 ORDER BY ord",
                params![slug, sql_int(message_seq)],
            )
        })
    }

    /// The effect stored in row `id` of `slug`; another project's row is not
    /// found.
    pub fn effect_by_id(&self, slug: &str, id: u64) -> Option<MessageEffect> {
        self.read_or_empty(slug, |conn| {
            effect_rows(
                conn,
                "SELECT id, body FROM message_effects WHERE project = ?1 AND id = ?2",
                params![slug, sql_int(id)],
            )
        })
        .pop()
    }

    /// The effects a page from `from_seq` on shows: of messages in it, or
    /// reported by a row in it. In message and turn order.
    pub fn effects_from(&self, slug: &str, from_seq: u64) -> Vec<MessageEffect> {
        self.read_or_empty(slug, |conn| {
            effect_rows(
                conn,
                "SELECT id, body FROM message_effects
                 WHERE project = ?1 AND (message_seq >= ?2 OR receipt_seq >= ?2)
                 ORDER BY message_seq, ord",
                params![slug, sql_int(from_seq)],
            )
        })
    }

    /// The verdicts the developer gave since `since_ms` and did not undo,
    /// oldest first, each with the message it answered: what learning
    /// reads of them.
    pub fn verdicts_since(&self, slug: &str, since_ms: u64) -> Vec<SaidVerdict> {
        self.read_or_empty(slug, |conn| {
            let rows: Vec<(i64, Option<String>, Option<i64>)> = conn
                .prepare_cached(
                    "SELECT e.id, e.body,
                       (SELECT t.reply_to FROM thread t
                        WHERE t.project = e.project AND t.seq = e.message_seq
                        ORDER BY t.id DESC LIMIT 1)
                     FROM message_effects e
                     WHERE e.project = ?1 AND e.kind = 'verdict' AND e.state <> 'undone'
                       AND e.created_at_ms >= ?2
                     ORDER BY e.created_at_ms, e.message_seq, e.ord",
                )?
                .query_map(params![slug, sql_int(since_ms)], |r| {
                    Ok((
                        r.get(0)?,
                        r.get_ref(1)?.as_str().ok().map(str::to_owned),
                        r.get(2)?,
                    ))
                })?
                .collect::<Result<_, _>>()?;
            Ok(rows
                .into_iter()
                .filter_map(|(id, body, answered)| {
                    let e = decode_effect(id, body)?;
                    let Effect::Verdict {
                        verdict,
                        item_id,
                        correction,
                        certainty,
                        ..
                    } = e.effect
                    else {
                        return None;
                    };
                    Some(SaidVerdict {
                        message_seq: e.message_seq,
                        answered_seq: answered.and_then(|s| u64::try_from(s).ok()),
                        item_id,
                        at_ms: e.created_at_ms,
                        verdict,
                        note: correction,
                        certainty,
                        state: e.state,
                    })
                })
                .collect())
        })
    }

    /// Confirm or Undo: the ledger as it changed (when it did) and the
    /// effect's new state, in one transaction. The effect is addressed by
    /// its row id within `slug`; one that is no longer stored fails the
    /// write, ledger included.
    pub fn commit_effect(
        &self,
        slug: &str,
        ledger: Option<&Ledger>,
        effect: &MessageEffect,
    ) -> Result<(), StoreError> {
        if ledger.is_some() && self.is_unreadable(slug) {
            return Err(DbError::Refused(format!(
                "the doppel ledger of {slug} could not be read; not overwriting it"
            ))
            .into());
        }
        let ledger = ledger.map(LedgerRows::split).transpose()?;
        let body = serde_json::to_string(effect).map_err(DbError::from)?;
        self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            if let Some(rows) = &ledger {
                write_ledger(&tx, slug, rows)?;
            }
            let changed = tx.execute(
                "UPDATE message_effects
                 SET state = ?3, pending_write = ?4, receipt_seq = ?5, updated_at_ms = ?6,
                     body = ?7
                 WHERE project = ?1 AND id = ?2",
                params![
                    slug,
                    sql_int(effect.id),
                    label(&effect.state),
                    i64::from(effect.pending_write),
                    effect.receipt_seq.map(sql_int),
                    sql_int(effect.updated_at_ms),
                    body,
                ],
            )?;
            if changed == 0 {
                return Err(DbError::Refused(format!(
                    "effect {} of {slug} is no longer stored",
                    effect.id
                )));
            }
            tx.commit()?;
            Ok(())
        })?;
        Ok(())
    }

    /// After a look: post doppel's `notice` and store the `Learned` effect
    /// it shows (`message_seq` and `receipt_seq` = the notice's seq), in one
    /// transaction. Returns both as written.
    pub fn commit_notice(
        &self,
        slug: &str,
        notice: ThreadMessage,
        effect: MessageEffect,
    ) -> Result<(ThreadMessage, MessageEffect), StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let mut notice = notice.clone();
            append_seq_tx(&tx, slug, EVENT_KEEP, &mut notice)?;
            let mut effect = effect.clone();
            effect.message_seq = notice.seq;
            effect.receipt_seq = Some(notice.seq);
            effect.id = insert_effect(&tx, slug, &effect)?;
            tx.commit()?;
            Ok((notice, effect))
        })?)
    }

    /// Post the answer to the developer's message `message_seq` (or the
    /// line saying it failed) and, when the message is `answering`, mark it
    /// `done`, in one transaction. A `failed` message stays failed.
    pub fn append_reply(
        &self,
        slug: &str,
        reply: ThreadMessage,
        message_seq: u64,
    ) -> Result<ThreadMessage, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let mut reply = reply.clone();
            append_seq_tx(&tx, slug, EVENT_KEEP, &mut reply)?;
            set_ingest_on(
                &tx,
                slug,
                message_seq,
                IngestState::Done,
                Some(IngestState::Answering),
            )?;
            tx.commit()?;
            Ok(reply)
        })?)
    }

    /// Send again: when the developer's message `seq` failed and every
    /// effect it has failed too (or it has none), delete those effects and
    /// set it `pending`, in one transaction. `false`, changing nothing,
    /// otherwise.
    pub fn clear_failed_message(&self, slug: &str, seq: u64) -> Result<bool, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            if ingest_of(&tx, slug, seq)?.as_deref() != Some("failed") {
                return Ok(false);
            }
            let unfailed: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM message_effects
                   WHERE project = ?1 AND message_seq = ?2 AND state <> 'failed')",
                params![slug, sql_int(seq)],
                |r| r.get(0),
            )?;
            if unfailed {
                return Ok(false);
            }
            tx.execute(
                "DELETE FROM message_effects WHERE project = ?1 AND message_seq = ?2",
                params![slug, sql_int(seq)],
            )?;
            set_ingest_on(&tx, slug, seq, IngestState::Pending, None)?;
            tx.commit()?;
            Ok(true)
        })?)
    }

    /// The last load of `slug`'s ledger failed: saving over it is refused.
    fn is_unreadable(&self, slug: &str) -> bool {
        self.shared
            .unreadable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(slug)
    }

    /// Remember that `slug`, registered at `root` (canonical, as the caller
    /// resolved it), was removed from raum at `removed_at_ms`. Its data
    /// stays where it is until the same root is registered again
    /// ([`Self::adopt_removed`]). A retired slug stays retired.
    pub fn note_removed(
        &self,
        slug: &str,
        root: &Path,
        removed_at_ms: u64,
    ) -> Result<(), StoreError> {
        let root = root_key(root);
        let at = i64::try_from(removed_at_ms).unwrap_or(i64::MAX);
        self.with_db(None, |conn| {
            conn.execute(
                "INSERT INTO removed_projects (slug, root, removed_at_ms) VALUES (?1, ?2, ?3)
                 ON CONFLICT (slug) DO UPDATE
                 SET root = excluded.root, removed_at_ms = excluded.removed_at_ms",
                params![slug, root, at],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    /// `new_slug` is being registered at `root` (canonical): hand it the
    /// data of the project last removed from the same root, in one
    /// transaction. Candidates are removed, not retired, not in `registered`
    /// and not `new_slug`, and have data; the newest removal wins. Nothing
    /// is adopted when `new_slug` already has data of its own.
    ///
    /// Every candidate is retired afterwards (writes refused, so a late run
    /// of the removed project cannot leave an orphan ledger), the adopted
    /// one's scratch directory deleted. `new_slug` itself is no longer
    /// removed. Returns the slug whose data was adopted.
    pub fn adopt_removed(
        &self,
        root: &Path,
        new_slug: &str,
        registered: &[String],
    ) -> Result<Option<String>, StoreError> {
        let key = root_key(root);
        let adopted = self.with_db(None, |conn| {
            conn.execute("DELETE FROM removed_projects WHERE slug = ?1", [new_slug])?;
            let candidates: Vec<String> = conn
                .prepare(
                    "SELECT slug FROM removed_projects WHERE root = ?1 AND retired = 0
                     ORDER BY removed_at_ms DESC, slug",
                )?
                .query_map([&key], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|slug| slug != new_slug && !registered.contains(slug))
                .collect();
            if candidates.is_empty() {
                return Ok(None);
            }
            // Files from before the database are part of a candidate's data.
            for slug in &candidates {
                self.import_legacy(conn, slug)?;
            }
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if has_data(&tx, new_slug)? {
                return Ok(None);
            }
            let mut old = None;
            for slug in &candidates {
                if has_data(&tx, slug)? {
                    old = Some(slug.clone());
                    break;
                }
            }
            let Some(old) = old else {
                return Ok(None);
            };
            // A read of the new slug may have left its import marker.
            tx.execute("DELETE FROM legacy_import WHERE project = ?1", [new_slug])?;
            for table in project_tables() {
                tx.execute(
                    &format!("UPDATE {table} SET project = ?1 WHERE project = ?2"),
                    [new_slug, old.as_str()],
                )?;
            }
            for slug in &candidates {
                tx.execute(
                    "UPDATE removed_projects SET retired = 1 WHERE slug = ?1",
                    [slug],
                )?;
            }
            tx.commit()?;
            Ok(Some(old))
        })?;
        if let Some(old) = &adopted {
            info!(
                project = new_slug,
                from = old.as_str(),
                "doppel: adopted a removed project's data"
            );
            {
                let mut db = self
                    .shared
                    .db
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                db.checked.remove(old.as_str());
                db.checked.remove(new_slug);
            }
            {
                let mut unreadable = self
                    .shared
                    .unreadable
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                unreadable.remove(old.as_str());
                unreadable.remove(new_slug);
            }
            let (from, to) = (self.project_dir(old), self.project_dir(new_slug));
            if from != to {
                move_project_dir(&from, &to);
            }
        }
        Ok(adopted)
    }

    /// Forget a project: every row it has and its scratch directory.
    /// Deliberately NOT called when a project is removed: removal keeps the
    /// project's doppel data ([`Self::note_removed`]), and the next
    /// registration of the same canonical root adopts it
    /// ([`Self::adopt_removed`]).
    pub fn forget(&self, slug: &str) {
        let cleared = self.with_db(None, |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for table in project_tables() {
                tx.execute(&format!("DELETE FROM {table} WHERE project = ?1"), [slug])?;
            }
            tx.commit()?;
            Ok(())
        });
        if let Err(e) = cleared {
            warn!(project = slug, error = %e, "doppel: forgetting a project failed");
        }
        self.shared
            .db
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .checked
            .remove(slug);
        self.shared
            .unreadable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(slug);
        let _ = fs::remove_dir_all(self.project_dir(slug));
    }

    fn read_or_empty<T>(
        &self,
        slug: &str,
        f: impl FnMut(&mut Connection) -> Result<Vec<T>, DbError>,
    ) -> Vec<T> {
        self.with_db(Some(slug), f).unwrap_or_else(|e| {
            warn!(project = slug, error = %e, "doppel: read failed");
            Vec::new()
        })
    }

    /// Run `f` on the database, opening it first and — when `slug` is given
    /// and this connection has not seen it yet — importing the project's
    /// legacy files. A database found corrupt is quarantined and `f` retried
    /// once on a fresh one.
    fn with_db<T>(
        &self,
        slug: Option<&str>,
        mut f: impl FnMut(&mut Connection) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let mut guard = self
            .shared
            .db
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let db = &mut *guard;
        let mut retried = false;
        loop {
            match self.run(db, slug, &mut f) {
                Err(e) if e.is_corruption() && !retried => {
                    retried = true;
                    // Dropping the connection closes it before the rename.
                    db.conn = None;
                    quarantine_db(&self.db_path(), &e);
                }
                other => return other,
            }
        }
    }

    fn run<T>(
        &self,
        db: &mut Db,
        slug: Option<&str>,
        f: &mut impl FnMut(&mut Connection) -> Result<T, DbError>,
    ) -> Result<T, DbError> {
        let conn = match &mut db.conn {
            Some(conn) => conn,
            slot @ None => {
                db.checked.clear();
                slot.insert(open_db(&self.db_path())?)
            }
        };
        if let Some(slug) = slug
            && !db.checked.contains(slug)
        {
            self.import_legacy(conn, slug)?;
            db.checked.insert(slug.to_string());
        }
        f(conn)
    }

    /// One-time import of `ledger.json`, `journal.jsonl` and `thread.jsonl`
    /// from the project's directory, in one transaction together with the
    /// `legacy_import` marker. The files are renamed to `*.imported` only
    /// after the commit, so a crash at any point leaves either the files or
    /// the rows (or both — the marker then keeps a second run from importing
    /// twice).
    fn import_legacy(&self, conn: &mut Connection, slug: &str) -> Result<(), DbError> {
        let dir = self.project_dir(slug);
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let present: Vec<PathBuf> = [LEGACY_LEDGER, LEGACY_JOURNAL, LEGACY_THREAD]
            .iter()
            .map(|name| dir.join(name))
            .filter(|path| path.exists())
            .collect();
        let imported_before: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM legacy_import WHERE project = ?1)",
            [slug],
            |r| r.get(0),
        )?;
        // A retired slug's data lives on under another slug: nothing is
        // written for it, not even the marker.
        if is_retired(&tx, slug)? {
            return Ok(());
        }
        if imported_before {
            drop(tx);
            if !present.is_empty() {
                warn!(
                    project = slug,
                    "doppel: legacy files found for a project imported before; set aside unread"
                );
                set_aside(&present, "imported");
            }
            return Ok(());
        }

        let mut corrupt_ledger = None;
        let ledger_path = dir.join(LEGACY_LEDGER);
        if let Some(raw) = read_legacy(&ledger_path)? {
            match serde_json::from_slice::<Ledger>(&raw) {
                Ok(ledger) => {
                    let exists: bool = tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM ledger WHERE project = ?1)",
                        [slug],
                        |r| r.get(0),
                    )?;
                    if exists {
                        warn!(
                            project = slug,
                            "doppel: database already has a ledger; legacy ledger set aside unread"
                        );
                    } else {
                        write_ledger(&tx, slug, &LedgerRows::split(&ledger)?)?;
                    }
                }
                Err(e) => {
                    warn!(
                        path = %ledger_path.display(),
                        error = %e,
                        "doppel: legacy ledger unparsable; quarantined"
                    );
                    corrupt_ledger = Some(ledger_path.clone());
                }
            }
        }
        let journal: Vec<JournalEntry> = read_legacy_lines(&dir.join(LEGACY_JOURNAL))?;
        for entry in &journal {
            insert_seq(&tx, slug, entry)?;
        }
        let thread: Vec<ThreadMessage> = read_legacy_lines(&dir.join(LEGACY_THREAD))?;
        for mut message in thread.iter().cloned() {
            SeqRecord::scrub(&mut message);
            insert_seq(&tx, slug, &message)?;
        }
        tx.execute(
            "INSERT INTO legacy_import (project, at_ms) VALUES (?1, ?2)",
            params![slug, now_ms() as i64],
        )?;
        tx.commit()?;

        if !present.is_empty() {
            info!(
                project = slug,
                journal = journal.len(),
                thread = thread.len(),
                "doppel: imported legacy files into the database"
            );
        }
        if let Some(path) = &corrupt_ledger {
            set_aside(std::slice::from_ref(path), "corrupt");
        }
        let rest: Vec<PathBuf> = present
            .into_iter()
            .filter(|p| Some(p) != corrupt_ledger.as_ref())
            .collect();
        set_aside(&rest, "imported");
        Ok(())
    }
}

/// Hand an adopted project's directory (`sources.json`: the user's consent
/// answers, watch and routine state) to its new slug. Run scratch space is
/// not worth keeping. What the new slug already has stays. A failure is
/// logged: the rows have moved, which is what matters.
fn move_project_dir(from: &Path, to: &Path) {
    if !from.exists() {
        return;
    }
    let _ = fs::remove_dir_all(from.join("runs"));
    let moved = if to.exists() {
        fs::read_dir(from).and_then(|entries| {
            for entry in entries {
                let entry = entry?;
                let target = to.join(entry.file_name());
                if !target.exists() {
                    fs::rename(entry.path(), target)?;
                }
            }
            fs::remove_dir_all(from)
        })
    } else {
        fs::rename(from, to)
    };
    if let Err(e) = moved {
        warn!(
            from = %from.display(),
            to = %to.display(),
            error = %e,
            "doppel: moving an adopted project's directory failed"
        );
    }
}

/// How a root is keyed in `removed_projects`.
fn root_key(root: &Path) -> String {
    root.to_string_lossy().into_owned()
}

/// Does `slug` have doppel data (more than an import marker)?
fn has_data(conn: &Connection, slug: &str) -> Result<bool, DbError> {
    for table in data_tables() {
        let found: bool = conn.query_row(
            &format!("SELECT EXISTS (SELECT 1 FROM {table} WHERE project = ?1)"),
            [slug],
            |r| r.get(0),
        )?;
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_retired(conn: &Connection, slug: &str) -> Result<bool, DbError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM removed_projects WHERE slug = ?1 AND retired = 1)",
        [slug],
        |r| r.get(0),
    )?)
}

/// Refuse a write under a slug whose data another project adopted.
fn ensure_live(conn: &Connection, slug: &str) -> Result<(), DbError> {
    if is_retired(conn, slug)? {
        return Err(DbError::Refused(format!(
            "the doppel data of {slug} now belongs to a re-added project; not writing it"
        )));
    }
    Ok(())
}

// ---- opening -----------------------------------------------------------

fn open_db(path: &Path) -> Result<Connection, DbError> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    if path.exists() && !path.is_file() {
        return Err(DbError::Unusable(format!(
            "{} is not a file",
            path.display()
        )));
    }
    let mut conn = Connection::open(path)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    let _mode: String = conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if check != "ok" {
        return Err(DbError::Unusable(check));
    }
    migrate(&mut conn)?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> Result<(), DbError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let mark: i32 = tx.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    let Ok(mut applied) = usize::try_from(version) else {
        return Err(DbError::Unusable(format!("schema version {version}")));
    };
    if applied > RELEASED_VERSION && mark != SCHEMA_MARK {
        // Written while migration 3 was still seven, numbered 3 to 9 (a
        // development build): run migration 3 again. It creates only what
        // is missing and keeps every row.
        info!(
            version,
            "doppel: database from a development build; bringing it to migration 3"
        );
        applied = RELEASED_VERSION;
    }
    if applied > MIGRATIONS.len() {
        // Written by a newer raum. Migrations only add, so the tables this
        // version knows are still there.
        warn!(
            version,
            known = MIGRATIONS.len(),
            "doppel: database is from a newer raum; using it as is"
        );
        return Ok(());
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(applied) {
        // An error in the row upgrade is an ordinary one: the transaction
        // rolls back, the database stays at its old version and the next
        // open retries.
        let index_missing = if i + 1 == UPGRADE_AT {
            add_missing_columns(&tx)?;
            upgrade_rows(&tx)?;
            !table_exists(&tx, "thread_fts")?
        } else {
            false
        };
        tx.execute_batch(sql).map_err(|e| {
            // A plain SQL error here means the tables are not what this
            // schema version expects (`table ... already exists`).
            // Failures of the additive migrations after the row upgrade
            // must leave the previous database in place for a retry.
            if i < UPGRADE_AT && e.sqlite_error_code() == Some(ErrorCode::Unknown) {
                DbError::Unusable(format!("migration {} failed: {e}", i + 1))
            } else {
                e.into()
            }
        })?;
        if index_missing {
            fill_thread_fts(&tx)?;
        }
    }
    if applied < MIGRATIONS.len() {
        tx.pragma_update(None, "user_version", MIGRATIONS.len() as i64)?;
        tx.pragma_update(None, "application_id", SCHEMA_MARK)?;
    }
    tx.commit()?;
    Ok(())
}

/// Add each of [`COLUMNS_ADDED_AT_3`] its table does not have yet.
fn add_missing_columns(tx: &Transaction<'_>) -> Result<(), DbError> {
    for (table, column, ty) in COLUMNS_ADDED_AT_3 {
        let present: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
            [table, column],
            |r| r.get(0),
        )?;
        if !present {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ty};"))?;
        }
    }
    Ok(())
}

fn table_exists(tx: &Transaction<'_>, name: &str) -> Result<bool, DbError> {
    Ok(tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [name],
        |r| r.get(0),
    )?)
}

/// Bring rows written before migration [`UPGRADE_AT`] up to it: thread
/// text redacted. A body that is not text, does not decode or does not
/// encode again is skipped and counted, its bytes left as they are for
/// salvage: no row's content can fail the migration. Journal rows are not
/// touched; a prompt journalled before has no author and reads as unknown.
fn upgrade_rows(tx: &Transaction<'_>) -> Result<(), DbError> {
    let rows = text_bodies(
        tx,
        "SELECT id, body FROM thread WHERE typeof(body) = 'text'",
    )?;
    let mut redacted = 0usize;
    let mut skipped = 0usize;
    for (id, body) in rows {
        let Some(Ok(mut message)) = body.map(|b| serde_json::from_str::<ThreadMessage>(&b)) else {
            skipped += 1;
            continue;
        };
        let before = message.clone();
        message.scrub();
        if message == before {
            continue;
        }
        let Ok(encoded) = serde_json::to_string(&message) else {
            skipped += 1;
            continue;
        };
        tx.execute(
            "UPDATE thread SET body = ?1 WHERE id = ?2",
            params![encoded, id],
        )?;
        redacted += 1;
    }
    if redacted + skipped > 0 {
        info!(
            redacted,
            skipped, "doppel: upgraded stored thread rows to the current schema"
        );
    }
    Ok(())
}

/// `id, body` of the rows `sql` selects; a body that is not valid UTF-8
/// text is `None`, so reading it can never fail a migration.
fn text_bodies(tx: &Transaction<'_>, sql: &str) -> Result<Vec<(i64, Option<String>)>, DbError> {
    let mut stmt = tx.prepare(sql)?;
    let rows = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get_ref(1)?.as_str().ok().map(str::to_owned)))
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

/// Index the developer's and doppel's stored messages for search, once,
/// when migration [`UPGRADE_AT`] created the index. Only bodies that are
/// text and decode are indexed, and only with their text scrubbed again.
/// Writes no `thread` row, so no trigger fires; an error rolls the
/// migration back like any other and the next open retries.
fn fill_thread_fts(tx: &Transaction<'_>) -> Result<(), DbError> {
    let rows = text_bodies(
        tx,
        "SELECT id, body FROM thread
         WHERE role IN ('user', 'doppel') AND typeof(body) = 'text' ORDER BY id",
    )?;
    let mut indexed = 0usize;
    let mut skipped = 0usize;
    for (id, body) in rows {
        let Some(Ok(mut message)) = body.map(|b| serde_json::from_str::<ThreadMessage>(&b)) else {
            skipped += 1;
            continue;
        };
        message.scrub();
        if message.text.is_empty() {
            continue;
        }
        tx.execute(
            "INSERT INTO thread_fts (rowid, text) VALUES (?1, ?2)",
            params![id, message.text],
        )?;
        indexed += 1;
    }
    if indexed + skipped > 0 {
        info!(
            indexed,
            skipped, "doppel: indexed the stored conversation for search"
        );
    }
    Ok(())
}

/// Rename an unusable database (and its WAL sidecars) to
/// `doppel.db.bad-<unix_ms>` so the next open starts a fresh one and the old
/// bytes stay on disk for salvage.
fn quarantine_db(path: &Path, cause: &DbError) {
    let stamp = now_ms();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(DB_FILE)
        .to_string();
    let aside = path.with_file_name(format!("{name}.bad-{stamp}"));
    match fs::rename(path, &aside) {
        Ok(()) => {
            warn!(
                path = %path.display(),
                backup = %aside.display(),
                error = %cause,
                "doppel: database unusable; quarantined it and started a fresh one",
            );
            for suffix in ["-wal", "-shm"] {
                let side = path.with_file_name(format!("{name}{suffix}"));
                if side.exists() {
                    let _ = fs::rename(
                        &side,
                        path.with_file_name(format!("{name}.bad-{stamp}{suffix}")),
                    );
                }
            }
        }
        Err(e) => warn!(
            path = %path.display(),
            error = %cause,
            rename_error = %e,
            "doppel: database unusable; quarantine rename failed",
        ),
    }
}

// ---- ledger ------------------------------------------------------------

/// A ledger split into the rows it is stored as.
struct LedgerRows {
    /// The ledger without `items` and `runs`.
    body: String,
    items: Vec<ListRow>,
    runs: Vec<ListRow>,
}

/// One element of a stored list: its JSON and the columns indexed from it.
struct ListRow {
    body: String,
    columns: Vec<Sql>,
}

/// A ledger list kept as rows ordered by `ord`.
struct ListTable {
    name: &'static str,
    /// JSON key of the list in the ledger.
    key: &'static str,
    columns: &'static [&'static str],
    index: fn(&Value) -> Vec<Sql>,
}

const ITEMS: ListTable = ListTable {
    name: "ledger_items",
    key: "items",
    columns: &[
        "id",
        "status",
        "kind",
        "watch",
        "created_at_ms",
        "updated_at_ms",
    ],
    index: |v| {
        vec![
            text(v, "id"),
            text(v, "status"),
            text(v, "kind"),
            opt_text(v, "watch"),
            int(v, "createdAtMs"),
            int(v, "updatedAtMs"),
        ]
    },
};

const RUNS: ListTable = ListTable {
    name: "ledger_runs",
    key: "runs",
    columns: &[
        "at_ms",
        "outcome",
        "cost_usd",
        "input_tokens",
        "output_tokens",
    ],
    index: |v| {
        vec![
            int(v, "atMs"),
            text(v, "outcome"),
            v.get("costUsd")
                .and_then(Value::as_f64)
                .map_or(Sql::Null, Sql::Real),
            int(v, "inputTokens"),
            int(v, "outputTokens"),
        ]
    },
};

impl LedgerRows {
    fn split(ledger: &Ledger) -> Result<Self, DbError> {
        let mut doc = serde_json::to_value(ledger)?;
        let mut list = |table: &ListTable| -> Result<Vec<ListRow>, DbError> {
            let Some(Value::Array(values)) = doc
                .as_object_mut()
                .and_then(|obj| obj.shift_remove(table.key))
            else {
                return Ok(Vec::new());
            };
            values
                .iter()
                .map(|v| {
                    Ok(ListRow {
                        body: serde_json::to_string(v)?,
                        columns: (table.index)(v),
                    })
                })
                .collect()
        };
        let items = list(&ITEMS)?;
        let runs = list(&RUNS)?;
        Ok(Self {
            body: serde_json::to_string(&doc)?,
            items,
            runs,
        })
    }
}

/// A ledger as read back: the raw JSON of every part.
struct StoredLedger {
    body: String,
    items: Vec<String>,
    runs: Vec<String>,
}

impl StoredLedger {
    fn assemble(&self) -> Result<Ledger, serde_json::Error> {
        let mut doc: Value = serde_json::from_str(&self.body)?;
        let Some(obj) = doc.as_object_mut() else {
            return Err(serde::de::Error::custom("ledger body is not a JSON object"));
        };
        let parse = |rows: &[String]| -> Result<Value, serde_json::Error> {
            rows.iter()
                .map(|r| serde_json::from_str(r))
                .collect::<Result<Vec<Value>, _>>()
                .map(Value::Array)
        };
        obj.insert(ITEMS.key.to_string(), parse(&self.items)?);
        obj.insert(RUNS.key.to_string(), parse(&self.runs)?);
        serde_json::from_value(doc)
    }

    /// The ledger without the item and run rows that do not read on their
    /// own, and those rows (body left empty). Fails when what is left still
    /// does not read: the body itself is broken.
    fn assemble_lenient(&self) -> Result<(Ledger, StoredLedger), serde_json::Error> {
        fn split<T: DeserializeOwned>(rows: &[String]) -> (Vec<String>, Vec<String>) {
            rows.iter()
                .cloned()
                .partition(|r| serde_json::from_str::<T>(r).is_ok())
        }
        let (items, bad_items) = split::<DoppelItem>(&self.items);
        let (runs, bad_runs) = split::<RunRecord>(&self.runs);
        let kept = StoredLedger {
            body: self.body.clone(),
            items,
            runs,
        };
        let dropped = StoredLedger {
            body: String::new(),
            items: bad_items,
            runs: bad_runs,
        };
        Ok((kept.assemble()?, dropped))
    }

    fn is_empty(&self) -> bool {
        self.items.is_empty() && self.runs.is_empty()
    }
}

fn read_ledger(conn: &Connection, slug: &str) -> Result<Option<StoredLedger>, DbError> {
    let Some(body) = conn
        .query_row("SELECT body FROM ledger WHERE project = ?1", [slug], |r| {
            r.get(0)
        })
        .optional()?
    else {
        return Ok(None);
    };
    Ok(Some(StoredLedger {
        body,
        items: list_bodies(conn, &ITEMS, slug)?,
        runs: list_bodies(conn, &RUNS, slug)?,
    }))
}

fn list_bodies(conn: &Connection, table: &ListTable, slug: &str) -> Result<Vec<String>, DbError> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT body FROM {} WHERE project = ?1 ORDER BY ord",
        table.name
    ))?;
    let rows = stmt
        .query_map([slug], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

fn write_ledger(tx: &Transaction<'_>, slug: &str, rows: &LedgerRows) -> Result<(), DbError> {
    let current: Option<String> = tx
        .query_row("SELECT body FROM ledger WHERE project = ?1", [slug], |r| {
            r.get(0)
        })
        .optional()?;
    if current.as_deref() != Some(rows.body.as_str()) {
        tx.execute(
            "INSERT INTO ledger (project, body) VALUES (?1, ?2)
             ON CONFLICT (project) DO UPDATE SET body = excluded.body",
            params![slug, rows.body],
        )?;
    }
    sync_list(tx, &ITEMS, slug, &rows.items)?;
    sync_list(tx, &RUNS, slug, &rows.runs)?;
    Ok(())
}

/// Bring `table`'s rows for `slug` in line with `rows`, writing only what
/// differs. A list trimmed at the front and appended to (the run history)
/// costs one delete for the dropped rows and an insert per new one.
fn sync_list(
    tx: &Transaction<'_>,
    table: &ListTable,
    slug: &str,
    rows: &[ListRow],
) -> Result<(), DbError> {
    let existing: Vec<(i64, String)> = {
        let mut stmt = tx.prepare_cached(&format!(
            "SELECT ord, body FROM {} WHERE project = ?1 ORDER BY ord",
            table.name
        ))?;
        stmt.query_map([slug], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?
    };
    let dropped = dropped_front(&existing, rows);
    if dropped > 0 {
        tx.execute(
            &format!("DELETE FROM {} WHERE project = ?1 AND ord < ?2", table.name),
            params![slug, existing[dropped].0],
        )?;
    }
    let kept = &existing[dropped..];
    let mut next_ord = existing.last().map_or(0, |(ord, _)| ord + 1);
    let mut upsert = tx.prepare_cached(&format!(
        "INSERT OR REPLACE INTO {} (project, ord, {}, body) VALUES (?1, ?2, {}, ?{})",
        table.name,
        table.columns.join(", "),
        placeholders(3, table.columns.len()),
        table.columns.len() + 3,
    ))?;
    for (i, row) in rows.iter().enumerate() {
        let ord = match kept.get(i) {
            Some((_, body)) if *body == row.body => continue,
            Some((ord, _)) => *ord,
            None => {
                next_ord += 1;
                next_ord - 1
            }
        };
        let mut values: Vec<&dyn ToSql> = Vec::with_capacity(table.columns.len() + 3);
        values.push(&slug);
        values.push(&ord);
        values.extend(row.columns.iter().map(|c| c as &dyn ToSql));
        values.push(&row.body);
        upsert.execute(values.as_slice())?;
    }
    if let Some((first_extra, _)) = kept.get(rows.len()) {
        tx.execute(
            &format!(
                "DELETE FROM {} WHERE project = ?1 AND ord >= ?2",
                table.name
            ),
            params![slug, first_extra],
        )?;
    }
    Ok(())
}

/// How many leading `existing` rows were dropped from the front of `rows`:
/// the smallest `k` with `existing[k..]` a prefix of `rows`, or `0` when the
/// lists do not line up that way.
fn dropped_front(existing: &[(i64, String)], rows: &[ListRow]) -> usize {
    let Some(first) = rows.first() else {
        return 0;
    };
    (0..existing.len())
        .filter(|&k| existing[k].1 == first.body)
        .find(|&k| {
            existing.len() - k <= rows.len()
                && existing[k..]
                    .iter()
                    .zip(rows)
                    .all(|((_, old), new)| *old == new.body)
        })
        .unwrap_or(0)
}

/// Move a ledger that no longer parses out of the way: its raw parts go to
/// the `quarantine` table and its rows are removed, so the next save starts
/// clean without overwriting what was there.
fn quarantine_ledger(
    tx: &Transaction<'_>,
    slug: &str,
    stored: &StoredLedger,
    err: &serde_json::Error,
) -> Result<(), DbError> {
    let raw = serde_json::json!({
        "ledger": stored.body,
        "items": stored.items,
        "runs": stored.runs,
    });
    tx.execute(
        "INSERT INTO quarantine (project, at_ms, reason, body) VALUES (?1, ?2, ?3, ?4)",
        params![slug, now_ms() as i64, err.to_string(), raw.to_string()],
    )?;
    for table in ["ledger", ITEMS.name, RUNS.name] {
        tx.execute(&format!("DELETE FROM {table} WHERE project = ?1"), [slug])?;
    }
    warn!(project = slug, error = %err, "doppel: ledger unparsable; quarantined");
    Ok(())
}

/// Set the item and run rows in `dropped` aside, the rest of the ledger
/// untouched.
fn quarantine_rows(
    tx: &Transaction<'_>,
    slug: &str,
    dropped: &StoredLedger,
    err: &serde_json::Error,
) -> Result<(), DbError> {
    let raw = serde_json::json!({ "items": dropped.items, "runs": dropped.runs });
    tx.execute(
        "INSERT INTO quarantine (project, at_ms, reason, body) VALUES (?1, ?2, ?3, ?4)",
        params![slug, now_ms() as i64, err.to_string(), raw.to_string()],
    )?;
    for (table, rows) in [(ITEMS.name, &dropped.items), (RUNS.name, &dropped.runs)] {
        for body in rows {
            tx.execute(
                &format!("DELETE FROM {table} WHERE project = ?1 AND body = ?2"),
                params![slug, body],
            )?;
        }
    }
    warn!(
        project = slug,
        items = dropped.items.len(),
        runs = dropped.runs.len(),
        error = %err,
        "doppel: unreadable ledger rows quarantined"
    );
    Ok(())
}

// ---- journal and thread --------------------------------------------------

/// A record kept as append-only rows with a per-project sequence number.
trait SeqRecord: Serialize + DeserializeOwned {
    const TABLE: &'static str;
    const COLUMNS: &'static [&'static str];
    /// Only rows of this `role` are trimmed by count; `None`: every row.
    const TRIM_ROLE: Option<&'static str>;
    fn seq(&self) -> u64;
    fn set_seq(&mut self, seq: u64);
    fn columns(&self) -> Vec<Sql>;
    /// Make the record safe to write: by default nothing to do.
    fn scrub(&mut self) {}
    /// Drop the oldest rows of `slug` once there are too many; `appended`
    /// was just inserted. By default: once the project holds more than
    /// `keep + JOURNAL_SLACK` rows (of [`Self::TRIM_ROLE`] when set), the
    /// oldest of them go so `keep` remain. The newest row always survives,
    /// so a seq is never handed out twice.
    fn trim(
        tx: &Transaction<'_>,
        slug: &str,
        keep: usize,
        _appended: &Self,
    ) -> Result<(), DbError> {
        let t = Self::TABLE;
        // `?2` is the role, or an unused parameter when every row counts.
        let (role, of_role) = match Self::TRIM_ROLE {
            Some(role) => (role, "AND role = ?2"),
            None => ("", "AND ?2 = ?2"),
        };
        let count: i64 = tx.query_row(
            &format!("SELECT COUNT(*) FROM {t} WHERE project = ?1 {of_role}"),
            params![slug, role],
            |r| r.get(0),
        )?;
        if count as usize > keep + JOURNAL_SLACK {
            tx.execute(
                &format!(
                    "DELETE FROM {t} WHERE project = ?1 {of_role} AND id <
                       (SELECT id FROM {t} WHERE project = ?1 {of_role}
                        ORDER BY id DESC LIMIT 1 OFFSET ?3)"
                ),
                params![slug, role, (keep - 1) as i64],
            )?;
        }
        Ok(())
    }
}

impl SeqRecord for JournalEntry {
    const TABLE: &'static str = "journal";
    const COLUMNS: &'static [&'static str] = &["at_ms", "kind", "session", "key", "author"];
    const TRIM_ROLE: Option<&'static str> = None;
    fn seq(&self) -> u64 {
        self.seq
    }
    fn set_seq(&mut self, seq: u64) {
        self.seq = seq;
    }
    fn columns(&self) -> Vec<Sql> {
        vec![
            Sql::Integer(self.at_ms as i64),
            Sql::Text(label(&self.kind)),
            Sql::Text(self.session.clone()),
            self.key.clone().map_or(Sql::Null, Sql::Text),
            self.author.map_or(Sql::Null, |a| Sql::Text(label(&a))),
        ]
    }
    /// Prompts the developer typed in the last [`TYPED_PROMPT_KEEP_MS`] are
    /// kept apart from the rest: watch reports and turn ends cannot push
    /// them out. They go once they are older than that, or past the newest
    /// [`TYPED_PROMPTS_MAX`]. Everything else is trimmed as by default.
    fn trim(tx: &Transaction<'_>, slug: &str, keep: usize, appended: &Self) -> Result<(), DbError> {
        let cutoff =
            i64::try_from(appended.at_ms.saturating_sub(TYPED_PROMPT_KEEP_MS)).unwrap_or(i64::MAX);
        let (evictable, typed): (i64, i64) = tx.query_row(
            "SELECT
               COALESCE(SUM(CASE WHEN author IS NOT 'typed' OR at_ms < ?2 THEN 1 ELSE 0 END), 0),
               COALESCE(SUM(CASE WHEN author = 'typed' THEN 1 ELSE 0 END), 0)
             FROM journal WHERE project = ?1",
            params![slug, cutoff],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if evictable as usize > keep + JOURNAL_SLACK {
            tx.execute(
                "DELETE FROM journal WHERE project = ?1 AND (author IS NOT 'typed' OR at_ms < ?3)
                   AND id < (SELECT id FROM journal
                             WHERE project = ?1 AND (author IS NOT 'typed' OR at_ms < ?3)
                             ORDER BY id DESC LIMIT 1 OFFSET ?2)",
                params![slug, (keep - 1) as i64, cutoff],
            )?;
        }
        if typed as usize > TYPED_PROMPTS_MAX {
            tx.execute(
                "DELETE FROM journal WHERE project = ?1 AND author = 'typed'
                   AND id < (SELECT id FROM journal WHERE project = ?1 AND author = 'typed'
                             ORDER BY id DESC LIMIT 1 OFFSET ?2)",
                params![slug, (TYPED_PROMPTS_MAX - 1) as i64],
            )?;
        }
        Ok(())
    }
}

impl SeqRecord for ThreadMessage {
    const TABLE: &'static str = "thread";
    const COLUMNS: &'static [&'static str] = &[
        "at_ms",
        "role",
        "item_id",
        "reply_to",
        "reply_certainty",
        "run_id",
        "scope",
        "ingest",
    ];
    /// Only activity lines go; the conversation is kept whole.
    const TRIM_ROLE: Option<&'static str> = Some("event");
    fn seq(&self) -> u64 {
        self.seq
    }
    fn set_seq(&mut self, seq: u64) {
        self.seq = seq;
    }
    fn columns(&self) -> Vec<Sql> {
        vec![
            Sql::Integer(self.at_ms as i64),
            Sql::Text(label(&self.role)),
            self.item_id.clone().map_or(Sql::Null, Sql::Text),
            self.reply_to.map_or(Sql::Null, |s| {
                Sql::Integer(i64::try_from(s).unwrap_or(i64::MAX))
            }),
            self.reply_certainty
                .map_or(Sql::Null, |c| Sql::Text(label(&c))),
            self.run_id.clone().map_or(Sql::Null, Sql::Text),
            Sql::Text(label(&self.scope)),
            self.ingest.map_or(Sql::Null, |i| Sql::Text(label(&i))),
        ]
    }
    /// Thread text loses its credentials before it is written.
    fn scrub(&mut self) {
        ThreadMessage::scrub(self);
    }
}

/// Append `record` with the next sequence number (one past the newest
/// row's), scrubbed first ([`SeqRecord::scrub`]: what is returned is what
/// was stored), then trim the oldest rows ([`SeqRecord::trim`]).
fn append_seq<T: SeqRecord>(
    conn: &mut Connection,
    slug: &str,
    keep: usize,
    record: &mut T,
) -> Result<(), DbError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    append_seq_tx(&tx, slug, keep, record)?;
    tx.commit()?;
    Ok(())
}

/// [`append_seq`] inside a transaction the caller commits.
fn append_seq_tx<T: SeqRecord>(
    tx: &Transaction<'_>,
    slug: &str,
    keep: usize,
    record: &mut T,
) -> Result<(), DbError> {
    record.scrub();
    let last: Option<i64> = tx
        .query_row(
            &format!(
                "SELECT seq FROM {t} WHERE project = ?1 ORDER BY id DESC LIMIT 1",
                t = T::TABLE
            ),
            [slug],
            |r| r.get(0),
        )
        .optional()?;
    record.set_seq(last.map_or(1, |s| s as u64 + 1));
    insert_seq(tx, slug, record)?;
    T::trim(tx, slug, keep, record)?;
    Ok(())
}

/// Replace the stored row `record.seq()` of `slug` with `record`, keeping
/// its place.
fn rewrite_seq<T: SeqRecord>(tx: &Transaction<'_>, slug: &str, record: &T) -> Result<(), DbError> {
    let body = serde_json::to_string(record)?;
    let seq = i64::try_from(record.seq()).unwrap_or(i64::MAX);
    let columns = record.columns();
    let set: Vec<String> = T::COLUMNS
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{c} = ?{}", i + 3))
        .collect();
    let mut values: Vec<&dyn ToSql> = Vec::with_capacity(T::COLUMNS.len() + 3);
    values.push(&slug);
    values.push(&seq);
    values.extend(columns.iter().map(|c| c as &dyn ToSql));
    values.push(&body);
    tx.execute(
        &format!(
            "UPDATE {} SET {}, body = ?{} WHERE project = ?1 AND seq = ?2",
            T::TABLE,
            set.join(", "),
            T::COLUMNS.len() + 3,
        ),
        values.as_slice(),
    )?;
    Ok(())
}

/// Insert one effect row; a duplicate key is an error. Returns its row id.
fn insert_effect(tx: &Transaction<'_>, slug: &str, e: &MessageEffect) -> Result<u64, DbError> {
    tx.execute(
        "INSERT INTO message_effects (project, message_seq, ord, kind, state, receipt_seq,
           created_at_ms, updated_at_ms, pending_write, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            slug,
            sql_int(e.message_seq),
            e.ord,
            e.kind(),
            label(&e.state),
            e.receipt_seq.map(sql_int),
            sql_int(e.created_at_ms),
            sql_int(e.updated_at_ms),
            i64::from(e.pending_write),
            serde_json::to_string(e)?,
        ],
    )?;
    Ok(u64::try_from(tx.last_insert_rowid()).unwrap_or_default())
}

/// An effect read from its row: the body decoded, `id` filled in. `None`
/// when the body is not text or does not decode.
fn decode_effect(id: i64, body: Option<String>) -> Option<MessageEffect> {
    let mut effect: MessageEffect = serde_json::from_str(&body?).ok()?;
    effect.id = u64::try_from(id).ok()?;
    Some(effect)
}

/// The effects `sql` selects as `id, body`, in its order; unreadable rows
/// are skipped.
fn effect_rows(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<MessageEffect>, DbError> {
    let rows: Vec<(i64, Option<String>)> = conn
        .prepare_cached(sql)?
        .query_map(params, |r| {
            Ok((r.get(0)?, r.get_ref(1)?.as_str().ok().map(str::to_owned)))
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, body)| decode_effect(id, body))
        .collect())
}

/// The thread rows `sql` selects as `body`, in its order; a body that is
/// not text or does not decode is skipped.
fn thread_rows(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<ThreadMessage>, DbError> {
    let bodies: Vec<Option<String>> = conn
        .prepare_cached(sql)?
        .query_map(params, |r| {
            Ok(r.get_ref(0)?.as_str().ok().map(str::to_owned))
        })?
        .collect::<Result<_, _>>()?;
    Ok(bodies
        .into_iter()
        .flatten()
        .filter_map(|b| serde_json::from_str(&b).ok())
        .collect())
}

/// The `ingest` column of message `seq`, or `None` when it has none or the
/// message is not stored.
fn ingest_of(conn: &Connection, slug: &str, seq: u64) -> Result<Option<String>, DbError> {
    Ok(conn
        .query_row(
            "SELECT ingest FROM thread WHERE project = ?1 AND seq = ?2 ORDER BY id DESC LIMIT 1",
            params![slug, sql_int(seq)],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

/// Is message `seq` still `pending`?
fn is_pending(conn: &Connection, slug: &str, seq: u64) -> Result<bool, DbError> {
    Ok(ingest_of(conn, slug, seq)?.as_deref() == Some("pending"))
}

/// Set message `seq`'s `ingest` column and, when its body is JSON text, the
/// same field in it; a body that is not is left as it is, so this cannot
/// fail on a malformed row. With `only_from`, only a message in that state
/// changes.
fn set_ingest_on(
    conn: &Connection,
    slug: &str,
    seq: u64,
    state: IngestState,
    only_from: Option<IngestState>,
) -> Result<usize, DbError> {
    let to = label(&state);
    let from = only_from.map(|s| label(&s));
    Ok(conn.execute(
        "UPDATE thread SET ingest = ?3,
           body = CASE WHEN typeof(body) = 'text' AND json_valid(body)
                       THEN json_set(body, '$.ingest', ?3) ELSE body END
         WHERE project = ?1 AND seq = ?2 AND (?4 IS NULL OR ingest = ?4)",
        params![slug, sql_int(seq), to, from],
    )?)
}

/// A `u64` as SQLite stores it.
fn sql_int(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn insert_seq<T: SeqRecord>(tx: &Transaction<'_>, slug: &str, record: &T) -> Result<(), DbError> {
    let body = serde_json::to_string(record)?;
    let seq = record.seq() as i64;
    let columns = record.columns();
    let mut stmt = tx.prepare_cached(&format!(
        "INSERT INTO {} (project, seq, {}, body) VALUES (?1, ?2, {}, ?{})",
        T::TABLE,
        T::COLUMNS.join(", "),
        placeholders(3, T::COLUMNS.len()),
        T::COLUMNS.len() + 3,
    ))?;
    let mut values: Vec<&dyn ToSql> = Vec::with_capacity(T::COLUMNS.len() + 3);
    values.push(&slug);
    values.push(&seq);
    values.extend(columns.iter().map(|c| c as &dyn ToSql));
    values.push(&body);
    stmt.execute(values.as_slice())?;
    Ok(())
}

/// Which rows of a journal or thread to read; always returned oldest first.
#[derive(Clone, Copy)]
enum Range {
    All,
    After(u64),
    Newest(usize),
}

fn read_seq<T: SeqRecord>(conn: &Connection, slug: &str, range: Range) -> Result<Vec<T>, DbError> {
    let t = T::TABLE;
    let after = format!("SELECT body FROM {t} WHERE project = ?1 AND seq > ?2 ORDER BY id");
    let (sql, bound) = match range {
        Range::All => (after, i64::MIN),
        Range::After(cursor) => (after, i64::try_from(cursor).unwrap_or(i64::MAX)),
        Range::Newest(limit) => (
            format!(
                "SELECT body FROM (SELECT id, body FROM {t} WHERE project = ?1
                   ORDER BY id DESC LIMIT ?2) ORDER BY id"
            ),
            i64::try_from(limit).unwrap_or(i64::MAX),
        ),
    };
    let mut stmt = conn.prepare_cached(&sql)?;
    // A body that is not text is skipped like one that does not parse: one
    // bad row must not empty the whole thread.
    let bodies = stmt
        .query_map(params![slug, bound], |r| {
            Ok(r.get_ref(0)?.as_str().ok().map(str::to_owned))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let total = bodies.len();
    let records: Vec<T> = bodies
        .iter()
        .flatten()
        .filter_map(|b| serde_json::from_str(b).ok())
        .collect();
    if records.len() < total {
        warn!(
            project = slug,
            table = t,
            skipped = total - records.len(),
            "doppel: skipped unparsable rows"
        );
    }
    Ok(records)
}

// ---- legacy files ----------------------------------------------------------

/// The file's bytes, or `None` when it does not exist.
fn read_legacy(path: &Path) -> Result<Option<Vec<u8>>, DbError> {
    match fs::read(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Every parsable line of a JSONL file, in file order. Unparsable lines are
/// skipped, as the file-based store did; the file itself is kept aside.
fn read_legacy_lines<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>, DbError> {
    let Some(raw) = read_legacy(path)? else {
        return Ok(Vec::new());
    };
    let lines: Vec<&[u8]> = raw
        .split(|b| *b == b'\n')
        .filter(|l| !l.trim_ascii().is_empty())
        .collect();
    let parsed: Vec<T> = lines
        .iter()
        .filter_map(|l| serde_json::from_slice(l.trim_ascii()).ok())
        .collect();
    if parsed.len() < lines.len() {
        warn!(
            path = %path.display(),
            skipped = lines.len() - parsed.len(),
            "doppel: skipped unparsable legacy lines"
        );
    }
    Ok(parsed)
}

/// Rename each file to `<name>.<tag>`, or `<name>.<tag>-<unix_ms>` when that
/// name is taken, so setting a file aside never replaces an earlier one.
fn set_aside(paths: &[PathBuf], tag: &str) {
    for path in paths {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut aside = path.with_file_name(format!("{name}.{tag}"));
        if aside.exists() {
            aside = path.with_file_name(format!("{name}.{tag}-{}", now_ms()));
        }
        if let Err(e) = fs::rename(path, &aside) {
            warn!(
                path = %path.display(),
                error = %e,
                "doppel: could not set a legacy file aside"
            );
        }
    }
}

// ---- helpers -------------------------------------------------------------

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// `?from, ?from+1, …` — `n` numbered SQL parameters.
fn placeholders(from: usize, n: usize) -> String {
    (from..from + n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The serde name of a unit enum variant (`"prompt"`, `"doppel"`).
fn label<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(s)) => s,
        _ => String::new(),
    }
}

fn text(v: &Value, key: &str) -> Sql {
    Sql::Text(
        v.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

fn opt_text(v: &Value, key: &str) -> Sql {
    v.get(key)
        .and_then(Value::as_str)
        .map_or(Sql::Null, |s| Sql::Text(s.to_string()))
}

fn int(v: &Value, key: &str) -> Sql {
    Sql::Integer(
        v.get(key)
            .and_then(Value::as_u64)
            .map_or(0, |n| i64::try_from(n).unwrap_or(i64::MAX)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    mod chat;
    use crate::doppel::duty::{DutyKind, NewDuty, Opened};
    use crate::doppel::effects::{Effect, Lean};
    use crate::doppel::model::{
        DoppelItem, Episode, ItemStatus, JournalKind, MessageScope, ReplyCertainty, RunRecord,
        ThreadRole,
    };
    use crate::doppel::origin::PromptAuthor;

    const KEY: &str = "sk-ant-api03-abcdefghijklmnop1234";
    const DAY_MS: u64 = 24 * 60 * 60 * 1000;

    fn entry(text: &str) -> JournalEntry {
        JournalEntry {
            kind: JournalKind::Prompt,
            session: "s".into(),
            text: text.into(),
            ..JournalEntry::default()
        }
    }

    fn message(text: &str) -> ThreadMessage {
        ThreadMessage {
            text: text.into(),
            ..ThreadMessage::default()
        }
    }

    fn item(id: &str) -> DoppelItem {
        DoppelItem {
            id: id.into(),
            title: format!("title {id}"),
            ..DoppelItem::default()
        }
    }

    fn run(at_ms: u64) -> RunRecord {
        RunRecord {
            at_ms,
            model: "m".into(),
            cost_usd: Some(0.25),
            ..RunRecord::default()
        }
    }

    fn raw(dir: &Path) -> Connection {
        Connection::open(dir.join(DB_FILE)).unwrap()
    }

    fn count(conn: &Connection, table: &str, slug: &str) -> i64 {
        conn.query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE project = ?1"),
            [slug],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn seqs<T: SeqRecord>(records: &[T]) -> Vec<u64> {
        records.iter().map(SeqRecord::seq).collect()
    }

    fn write_jsonl<T: Serialize>(path: &Path, records: &[T]) {
        let mut out = Vec::new();
        for r in records {
            serde_json::to_writer(&mut out, r).unwrap();
            out.push(b'\n');
        }
        fs::write(path, out).unwrap();
    }

    fn names_starting(dir: &Path, prefix: &str) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.starts_with(prefix))
            .collect()
    }

    #[test]
    fn ledger_round_trips_and_missing_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        assert_eq!(store.load_ledger("p"), Ledger::default());
        let ledger = Ledger {
            items: vec![item("abc123")],
            runs: vec![run(5)],
            paused: true,
            journal_cursor: 7,
            ..Ledger::default()
        };
        store.save_ledger("p", &ledger).unwrap();
        assert_eq!(store.load_ledger("p"), ledger);
        // A second handle reads what the first wrote.
        assert_eq!(DoppelStore::new(dir.path()).load_ledger("p"), ledger);
    }

    #[test]
    fn a_ledger_saved_before_days_existed_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let ledger = Ledger {
            runs: vec![run(5)],
            journal_cursor: 7,
            ..Ledger::default()
        };
        store.save_ledger("p", &ledger).unwrap();
        // The body as main writes it: no `days` key at all.
        let body: String = raw(dir.path())
            .query_row("SELECT body FROM ledger WHERE project = 'p'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(!body.contains("\"days\""), "{body}");
        let loaded = DoppelStore::new(dir.path()).load_ledger("p");
        assert!(loaded.days.is_empty());
        assert_eq!(loaded, ledger);
    }

    #[test]
    fn run_days_survive_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let mut ledger = Ledger::default();
        ledger.record_run(run(3 * DAY_MS + 5));
        ledger.record_run(run(4 * DAY_MS + 5));
        assert_eq!(ledger.days.len(), 2);
        store.save_ledger("p", &ledger).unwrap();
        let loaded = DoppelStore::new(dir.path()).load_ledger("p");
        assert_eq!(loaded.days, ledger.days);
        assert_eq!(loaded.days[&4].cost_micros, 250_000);
    }

    #[test]
    fn hydration_progress_round_trips_with_the_knowledge() {
        use crate::doppel::hydrate::{Hydration, HydrationPhase, HydrationState};
        use crate::doppel::knowledge::Knowledge;
        use crate::doppel::origin::Origin;
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let mut ledger = Ledger {
            knowledge: Knowledge {
                last_study_ms: 42,
                hydration: Hydration {
                    state: HydrationState::Running,
                    phase: Some(HydrationPhase::Chats),
                    started_at_ms: 40,
                    finished_at_ms: 0,
                    sessions_read: 31,
                    files_read: 12,
                    reason: None,
                },
                ..Knowledge::default()
            },
            ..Ledger::default()
        };
        ledger.knowledge.learn(
            "f1".into(),
            "deploy",
            "Deployed to Fly.io",
            Origin::ModelFromProject,
            41,
        );
        store.save_ledger("p", &ledger).unwrap();
        assert_eq!(store.load_ledger("p"), ledger);

        ledger.knowledge.hydration.state = HydrationState::Failed;
        ledger.knowledge.hydration.phase = None;
        ledger.knowledge.hydration.reason = Some("the harness timed out".into());
        store.save_ledger("p", &ledger).unwrap();
        assert_eq!(DoppelStore::new(dir.path()).load_ledger("p"), ledger);
    }

    #[test]
    fn ledger_save_writes_only_changed_rows() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let mut ledger = Ledger {
            items: vec![item("a"), item("b"), item("c")],
            runs: (1..=5).map(run).collect(),
            ..Ledger::default()
        };
        store.save_ledger("p", &ledger).unwrap();

        // Run history trimmed at the front and appended to; one item changed.
        ledger.runs.drain(..2);
        ledger.runs.extend([run(6), run(7)]);
        ledger.items[1].status = ItemStatus::Done;
        store.save_ledger("p", &ledger).unwrap();
        assert_eq!(store.load_ledger("p"), ledger);

        let conn = raw(dir.path());
        let ords: Vec<(i64, i64)> = conn
            .prepare("SELECT ord, at_ms FROM ledger_runs WHERE project = 'p' ORDER BY ord")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        // The surviving runs kept their rows; the new ones went after them.
        assert_eq!(ords, vec![(2, 3), (3, 4), (4, 5), (5, 6), (6, 7)]);
        let status: String = conn
            .query_row(
                "SELECT status FROM ledger_items WHERE project = 'p' AND id = 'b'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(status, "done");

        // Shrinking the lists removes the extra rows.
        ledger.items.truncate(1);
        ledger.runs.clear();
        store.save_ledger("p", &ledger).unwrap();
        assert_eq!(store.load_ledger("p"), ledger);
        assert_eq!(count(&conn, "ledger_items", "p"), 1);
        assert_eq!(count(&conn, "ledger_runs", "p"), 0);
    }

    #[test]
    fn corrupt_ledger_is_quarantined_not_clobbered() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let ledger = Ledger {
            items: vec![item("x")],
            ..Ledger::default()
        };
        store.save_ledger("p", &ledger).unwrap();
        let conn = raw(dir.path());
        conn.execute(
            "UPDATE ledger SET body = '{not json' WHERE project = 'p'",
            [],
        )
        .unwrap();

        assert_eq!(store.load_ledger("p"), Ledger::default());
        let kept: String = conn
            .query_row("SELECT body FROM quarantine WHERE project = 'p'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(kept.contains("{not json") && kept.contains("title x"));
        assert_eq!(count(&conn, "ledger_items", "p"), 0);
        // The next save starts clean.
        store.save_ledger("p", &ledger).unwrap();
        assert_eq!(store.load_ledger("p"), ledger);
    }

    /// A row a newer build wrote (a status this one does not know) costs
    /// that row, not the whole ledger.
    #[test]
    fn an_unreadable_item_row_is_set_aside_alone() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let ledger = Ledger {
            items: vec![item("x"), item("y")],
            ..Ledger::default()
        };
        store.save_ledger("p", &ledger).unwrap();
        let conn = raw(dir.path());
        conn.execute(
            "UPDATE ledger_items SET body = replace(body, '\"status\":\"open\"', \
             '\"status\":\"from_the_future\"') WHERE project = 'p' AND ord = \
             (SELECT MIN(ord) FROM ledger_items WHERE project = 'p')",
            [],
        )
        .unwrap();

        let loaded = store.load_ledger("p");
        assert_eq!(loaded.items, vec![item("y")]);
        let kept: String = conn
            .query_row("SELECT body FROM quarantine WHERE project = 'p'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(kept.contains("from_the_future"));
        // Set aside once, not on every load.
        assert_eq!(store.load_ledger("p"), loaded);
        assert_eq!(count(&conn, "quarantine", "p"), 1);
    }

    #[test]
    fn save_after_a_failed_load_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        store
            .shared
            .unreadable
            .lock()
            .unwrap()
            .insert("p".to_string());
        assert!(store.save_ledger("p", &Ledger::default()).is_err());
        let _ = store.load_ledger("p");
        assert!(store.save_ledger("p", &Ledger::default()).is_ok());
    }

    #[test]
    fn journal_assigns_sequence_and_filters_by_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        for t in ["a", "b", "c"] {
            store.append_journal("p", entry(t)).unwrap();
        }
        let since = store.journal_since("p", 1);
        assert_eq!(
            since
                .iter()
                .map(|e| (e.seq, e.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(2, "b"), (3, "c")]
        );
        assert!(store.journal_since("other", 0).is_empty());
    }

    #[test]
    fn journal_compacts_but_keeps_sequence_monotonic() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let total = JOURNAL_KEEP + JOURNAL_SLACK + 3;
        for i in 0..total {
            store.append_journal("p", entry(&i.to_string())).unwrap();
        }
        let all = store.read_journal("p");
        assert!(all.len() <= JOURNAL_KEEP + JOURNAL_SLACK);
        assert_eq!(all.last().unwrap().seq, total as u64);
        assert!(all.windows(2).all(|w| w[1].seq == w[0].seq + 1));
    }

    #[test]
    fn journal_trims_to_keep_and_cursor_reads_past_the_trim() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let full = JOURNAL_KEEP + JOURNAL_SLACK;
        for i in 0..full {
            store.append_journal("p", entry(&i.to_string())).unwrap();
        }
        assert_eq!(store.read_journal("p").len(), full);
        // The append that finds the journal full trims it to its window.
        store.append_journal("p", entry("over")).unwrap();
        let all = store.read_journal("p");
        assert_eq!(all.len(), JOURNAL_KEEP);
        let last = (full + 1) as u64;
        assert_eq!(
            seqs(&all),
            ((last - JOURNAL_KEEP as u64 + 1)..=last).collect::<Vec<_>>()
        );
        // A cursor behind the trim gets everything kept; one inside it the rest.
        assert_eq!(store.journal_since("p", 0), all);
        assert_eq!(
            seqs(&store.journal_since("p", last - 2)),
            vec![last - 1, last]
        );
        assert!(store.journal_since("p", last).is_empty());
        assert_eq!(
            store.append_journal("p", entry("next")).unwrap().seq,
            last + 1
        );
    }

    #[test]
    fn thread_appends_in_order_and_reads_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        for t in ["one", "two", "three"] {
            store.append_thread("p", message(t)).unwrap();
        }
        let last_two = store.read_thread("p", 2);
        assert_eq!(
            last_two
                .iter()
                .map(|m| (m.seq, m.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(2, "two"), (3, "three")]
        );
        assert_eq!(store.read_thread("p", usize::MAX).len(), 3);
        assert!(store.read_thread("other", 10).is_empty());
    }

    fn event(text: &str) -> ThreadMessage {
        ThreadMessage {
            role: ThreadRole::Event,
            ..message(text)
        }
    }

    #[test]
    fn thread_trims_to_its_window() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        for i in 0..=EVENT_KEEP + JOURNAL_SLACK {
            store.append_thread("p", event(&i.to_string())).unwrap();
        }
        let all = store.read_thread("p", usize::MAX);
        assert_eq!(all.len(), EVENT_KEEP);
        assert_eq!(
            all.last().unwrap().seq,
            (EVENT_KEEP + JOURNAL_SLACK + 1) as u64
        );
    }

    #[test]
    fn thread_text_is_redacted_before_it_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let written = store
            .append_thread("p", message(&format!("use the key {KEY} please")))
            .unwrap();
        assert!(!written.text.contains(KEY), "{}", written.text);
        assert!(written.text.starts_with("use the key "));
        let stored: String = raw(dir.path())
            .query_row("SELECT body FROM thread WHERE project = 'p'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(!stored.contains(KEY), "{stored}");
        assert_eq!(store.read_thread("p", 1), vec![written]);
    }

    #[test]
    fn legacy_thread_import_is_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let pdir = dir.path().join("p");
        fs::create_dir_all(&pdir).unwrap();
        let thread = [ThreadMessage {
            seq: 1,
            role: ThreadRole::User,
            ..message(&format!("token {KEY}"))
        }];
        write_jsonl(&pdir.join(LEGACY_THREAD), &thread);
        let journal = [JournalEntry {
            seq: 1,
            ..entry("[raum-msg-1a2b3c Message]\nhi\n[/raum-msg-1a2b3c]")
        }];
        write_jsonl(&pdir.join(LEGACY_JOURNAL), &journal);
        let store = DoppelStore::new(dir.path());

        let read = store.read_thread("p", 10);
        assert_eq!(read.len(), 1);
        assert!(!read[0].text.contains(KEY), "{}", read[0].text);
        // Nobody recorded who wrote an imported prompt: it is unknown,
        // never guessed from its text.
        let imported = &store.read_journal("p")[0];
        assert_eq!(imported.author, None);
        assert_eq!(imported.prompt_author(), Some(PromptAuthor::Unknown));
        let author: Option<String> = raw(dir.path())
            .query_row("SELECT author FROM journal WHERE project = 'p'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(author, None);
    }

    /// A database as released raum wrote it, at schema 2.
    fn v2_database(dir: &Path) {
        let conn = raw(dir);
        conn.execute_batch(MIGRATIONS[0]).unwrap();
        conn.execute_batch(MIGRATIONS[1]).unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
        let thread = [
            serde_json::json!({"seq": 1, "atMs": 5, "role": "user", "text": format!("my key {KEY}")}),
            serde_json::json!({"seq": 2, "atMs": 6, "role": "doppel", "text": "Got it."}),
        ];
        for (i, body) in thread.iter().enumerate() {
            conn.execute(
                "INSERT INTO thread (project, seq, at_ms, role, body) VALUES ('p', ?1, 0, 'user', ?2)",
                params![i as i64 + 1, body.to_string()],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO thread (project, seq, at_ms, role, body) VALUES ('p', 3, 0, 'user', '{broken')",
            [],
        )
        .unwrap();
        let journal = [
            (
                "prompt",
                "[raum-msg-1a2b3c Message]\nhi\n[/raum-msg-1a2b3c]",
            ),
            ("prompt", "fix the flaky test"),
            ("prompt", "Add a test.\n\n(doppel:ab12cd)"),
            ("fact", "CI is red"),
        ];
        for (i, (kind, text)) in journal.iter().enumerate() {
            let body =
                serde_json::json!({"seq": i + 1, "kind": kind, "session": "s", "text": text});
            conn.execute(
                "INSERT INTO journal (project, seq, at_ms, kind, session, body)
                 VALUES ('p', ?1, 0, ?2, 's', ?3)",
                params![i as i64 + 1, kind, body.to_string()],
            )
            .unwrap();
        }
    }

    fn snapshot(conn: &Connection) -> Vec<(String, Sql, Option<String>)> {
        let mut out: Vec<(String, Sql, Option<String>)> = conn
            .prepare("SELECT 'thread', body, NULL FROM thread ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        out.extend(
            conn.prepare("SELECT 'journal', body, author FROM journal ORDER BY id")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
        );
        out
    }

    #[test]
    fn an_old_database_upgrades_its_rows_once() {
        let dir = tempfile::tempdir().unwrap();
        v2_database(dir.path());
        let store = DoppelStore::new(dir.path());

        let thread = store.read_thread("p", 10);
        assert_eq!(seqs(&thread), vec![1, 2]);
        assert!(!thread[0].text.contains(KEY), "{}", thread[0].text);
        assert!(thread[0].text.starts_with("my key "));
        assert_eq!(thread[1].text, "Got it.");

        let conn = raw(dir.path());
        assert_eq!(schema(&conn), (MIGRATIONS.len() as i64, SCHEMA_MARK));
        // Journal rows are not touched: no prompt's author is guessed.
        let authors: Vec<Option<String>> = conn
            .prepare("SELECT author FROM journal WHERE project = 'p' ORDER BY seq")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(authors, [None, None, None, None]);
        let journal = store.read_journal("p");
        for prompt in &journal[..3] {
            assert_eq!(prompt.prompt_author(), Some(PromptAuthor::Unknown));
        }
        assert_eq!(journal[3].prompt_author(), None);
        // The unparsable row is left as it was.
        let broken: String = conn
            .query_row("SELECT body FROM thread WHERE seq = 3", [], |r| r.get(0))
            .unwrap();
        assert_eq!(broken, "{broken");

        // Opening it again changes nothing.
        let before = snapshot(&conn);
        drop(store);
        let again = DoppelStore::new(dir.path());
        assert_eq!(again.read_thread("p", 10), thread);
        assert_eq!(snapshot(&conn), before);
    }

    /// `user_version` and `application_id` of a database.
    fn schema(conn: &Connection) -> (i64, i32) {
        (
            conn.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap(),
            conn.query_row("PRAGMA application_id", [], |r| r.get(0))
                .unwrap(),
        )
    }

    /// A database at the released schema `version` (1 or 2) with good rows
    /// for projects `a` and `b` and rows no reader can parse: truncated JSON,
    /// valid JSON of the wrong shape, a BLOB.
    fn old_database_with_malformed_rows(dir: &Path, version: usize) {
        assert!(version <= RELEASED_VERSION, "raum never shipped {version}");
        let conn = raw(dir);
        for sql in &MIGRATIONS[..version] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", version as i64)
            .unwrap();
        let thread = |project: &str, seq: i64, body: Sql| {
            conn.execute(
                "INSERT INTO thread (project, seq, at_ms, role, body)
                 VALUES (?1, ?2, ?2, 'user', ?3)",
                params![project, seq, body],
            )
            .unwrap();
        };
        let text = |v: Value| Sql::Text(v.to_string());
        thread(
            "a",
            1,
            text(serde_json::json!({"seq": 1, "atMs": 1, "role": "doppel", "text": "Shall I?"})),
        );
        thread(
            "a",
            2,
            text(
                serde_json::json!({"seq": 2, "atMs": 2, "role": "user", "text": format!("yes, {KEY}")}),
            ),
        );
        thread(
            "a",
            3,
            Sql::Text(r#"{"seq":3,"atMs":3,"role":"user","text":"cut sho"#.into()),
        );
        thread("a", 4, Sql::Text(r#"{"role":"nobody","text":7}"#.into()));
        thread("a", 5, Sql::Blob(vec![0xff, 0x00, 0x7b, 0x22]));
        thread(
            "b",
            1,
            text(serde_json::json!({"seq": 1, "atMs": 1, "role": "doppel", "text": "Hello."})),
        );
        thread(
            "b",
            2,
            text(
                serde_json::json!({"seq": 2, "atMs": 2, "role": "user", "text": format!("key {KEY}")}),
            ),
        );
        let journal = [
            (
                "a",
                "prompt",
                r#"{"seq":1,"kind":"prompt","session":"s","text":"fix it"}"#,
            ),
            (
                "a",
                "prompt",
                r#"{"seq":2,"kind":"prompt","session":"s","text":"#,
            ),
            (
                "b",
                "fact",
                r#"{"seq":1,"kind":"fact","session":"ci","text":"CI is red"}"#,
            ),
        ];
        for (i, (project, kind, body)) in journal.into_iter().enumerate() {
            conn.execute(
                "INSERT INTO journal (project, seq, at_ms, kind, session, body)
                 VALUES (?1, ?2, 0, ?3, 's', ?4)",
                params![project, i as i64 + 1, kind, body],
            )
            .unwrap();
        }
    }

    #[test]
    fn an_old_database_with_malformed_rows_upgrades_without_quarantine() {
        let dir = tempfile::tempdir().unwrap();
        old_database_with_malformed_rows(dir.path(), 2);
        let bad_bodies = |conn: &Connection| -> Vec<Sql> {
            conn.prepare("SELECT body FROM thread WHERE project = 'a' AND seq >= 3 ORDER BY seq")
                .unwrap()
                .query_map([], |r| r.get::<_, Sql>(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        let bad_before = bad_bodies(&raw(dir.path()));
        assert_eq!(bad_before.len(), 3);

        let store = DoppelStore::new(dir.path());
        let a = store.read_thread("a", 10);
        let b = store.read_thread("b", 10);
        assert!(names_starting(dir.path(), "doppel.db.bad-").is_empty());
        let conn = raw(dir.path());
        assert_eq!(schema(&conn), (MIGRATIONS.len() as i64, SCHEMA_MARK));

        // The valid rows of both projects are there, redacted.
        assert_eq!(seqs(&a), vec![1, 2]);
        assert_eq!(seqs(&b), vec![1, 2]);
        assert_eq!(a[0].text, "Shall I?");
        assert!(a[1].text.starts_with("yes, ") && !a[1].text.contains(KEY));
        assert!(b[1].text.starts_with("key ") && !b[1].text.contains(KEY));
        let stored: Vec<String> = conn
            .prepare("SELECT body FROM thread WHERE typeof(body) = 'text'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(stored.iter().all(|body| !body.contains(KEY)));
        // The bad bodies are byte for byte what they were.
        assert_eq!(bad_bodies(&conn), bad_before);
        assert_eq!(store.thread_message("a", 5), None);
        assert_eq!(store.thread_message("a", 2).as_ref(), Some(&a[1]));
        // The good journal rows read; the bad one is skipped.
        assert_eq!(store.read_journal("a").len(), 1);
        assert_eq!(store.read_journal("b").len(), 1);

        // The project keeps working.
        let next = store.append_thread("a", message("and now?")).unwrap();
        assert_eq!(next.seq, 6);
        assert_eq!(store.read_thread("a", 10).len(), 3);

        // A second open changes nothing.
        let before = snapshot(&conn);
        drop(store);
        let again = DoppelStore::new(dir.path());
        assert_eq!(again.read_thread("b", 10), b);
        assert_eq!(snapshot(&conn), before);
        assert!(names_starting(dir.path(), "doppel.db.bad-").is_empty());

        // Search finds the valid rows of both projects, none of the bad
        // ones, and not the credential.
        let found = |slug: &str, query: &str| -> Vec<(String, u64)> {
            again
                .search_thread(slug, query, 10)
                .into_iter()
                .map(|(p, m)| (p, m.seq))
                .collect()
        };
        assert_eq!(found("a", "shall"), vec![("a".into(), 1)]);
        assert_eq!(found("a", "yes"), vec![("a".into(), 2)]);
        assert_eq!(found("b", "hello"), vec![("b".into(), 1)]);
        assert!(found("a", "cut").is_empty());
        assert!(found("a", "abcdefghijklmnop1234").is_empty());
        assert!(found("b", "abcdefghijklmnop1234").is_empty());
        assert_eq!(bad_bodies(&conn)[..3], bad_before[..]);

        // Writes touching a malformed or BLOB body go through the triggers
        // without an error, and a repaired row becomes searchable.
        conn.execute(
            "INSERT INTO thread (project, seq, at_ms, role, body)
             VALUES ('a', 20, 20, 'user', '{\"text\":\"half')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO thread (project, seq, at_ms, role, body)
             VALUES ('a', 21, 21, 'doppel', x'7b2274657874223a2268696464656e227d')",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE thread SET body = '{\"text\":7' WHERE project = 'a' AND seq = 4",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE thread SET body = x'00ff' WHERE project = 'a' AND seq = 5",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM thread WHERE project = 'a' AND seq = 20", [])
            .unwrap();
        assert!(found("a", "hidden").is_empty());
        conn.execute(
            "UPDATE thread SET body = ?1 WHERE project = 'a' AND seq = 3",
            [serde_json::json!({"seq": 3, "atMs": 3, "role": "user",
                "text": "repaired parser crash"})
            .to_string()],
        )
        .unwrap();
        assert_eq!(found("a", "repaired"), vec![("a".into(), 3)]);
        conn.execute("DELETE FROM thread WHERE project = 'a' AND seq = 3", [])
            .unwrap();
        assert!(found("a", "repaired").is_empty());
        assert!(names_starting(dir.path(), "doppel.db.bad-").is_empty());
    }

    #[test]
    fn an_old_database_gains_message_effects() {
        for version in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            old_database_with_malformed_rows(dir.path(), version);
            let store = DoppelStore::new(dir.path());
            // The thread reads as it did; nothing was quarantined.
            assert_eq!(seqs(&store.read_thread("a", 10)), vec![1, 2], "{version}");
            assert_eq!(seqs(&store.read_thread("b", 10)), vec![1, 2], "{version}");
            assert!(names_starting(dir.path(), "doppel.db.bad-").is_empty());
            let conn = raw(dir.path());
            assert_eq!(schema(&conn), (MIGRATIONS.len() as i64, SCHEMA_MARK));
            assert_eq!(count(&conn, "message_effects", "a"), 0);
            let indexes: Vec<String> = conn
                .prepare(
                    "SELECT name FROM sqlite_master
                     WHERE type = 'index' AND tbl_name = 'message_effects' AND sql IS NOT NULL
                     ORDER BY name",
                )
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(
                indexes,
                vec![
                    "message_effects_by_kind",
                    "message_effects_by_receipt",
                    "message_effects_pending"
                ]
            );
            // A turn can be committed in it right away.
            let written = store
                .commit_turn(
                    "a",
                    turn(2, None, vec![effect(0)], vec![receipt("Noted.", &[0])]),
                )
                .unwrap();
            assert!(matches!(written, TurnWritten::Now { .. }));
            assert_eq!(store.effects_for("a", 2).len(), 1);
            // The malformed rows are still there, untouched.
            let bodies: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM thread WHERE project = 'a' AND seq BETWEEN 3 AND 5",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(bodies, 3);
        }
    }

    #[test]
    fn an_old_database_gains_duties() {
        for version in [1, 2] {
            let dir = tempfile::tempdir().unwrap();
            old_database_with_malformed_rows(dir.path(), version);
            let store = DoppelStore::new(dir.path());
            // Its rows read as they did; nothing was quarantined.
            assert_eq!(seqs(&store.read_thread("a", 10)), vec![1, 2], "{version}");
            assert_eq!(seqs(&store.read_thread("b", 10)), vec![1, 2], "{version}");
            assert_eq!(store.read_journal("b").len(), 1, "{version}");
            assert!(names_starting(dir.path(), "doppel.db.bad-").is_empty());
            let conn = raw(dir.path());
            assert_eq!(schema(&conn), (MIGRATIONS.len() as i64, SCHEMA_MARK));
            assert!(store.duties("a", DutyFilter::All).is_empty());
            let indexes: Vec<String> = conn
                .prepare(
                    "SELECT name FROM sqlite_master
                     WHERE type = 'index' AND tbl_name = 'duties' AND sql IS NOT NULL
                     ORDER BY name",
                )
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(
                indexes,
                vec!["duties_by_subject", "duties_by_update", "duties_live"]
            );
            // A duty can be opened in it right away.
            let opened = store.open_duty("a", duty_row("ci:build"), 5).unwrap();
            assert!(matches!(opened, Opened::New(_)), "{version}");
            assert_eq!(store.duties("a", DutyFilter::Live).len(), 1);
        }
    }

    /// Every table migration 3 creates.
    const TABLES_AT_3: &[&str] = &[
        "duties",
        "episodes",
        "log_signatures",
        "log_windows",
        "message_effects",
        "runtime_gaps",
        "runtime_state",
        "thread_fts",
    ];

    fn missing_tables(conn: &Connection) -> Vec<&'static str> {
        TABLES_AT_3
            .iter()
            .copied()
            .filter(|table| {
                !conn
                    .query_row(
                        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = ?1)",
                        [table],
                        |r| r.get::<_, bool>(0),
                    )
                    .unwrap()
            })
            .collect()
    }

    #[test]
    fn a_development_database_numbered_the_old_way_reaches_migration_3() {
        // Written while migration 3 was seven: its last one (9), and lane 2's
        // 7 (log tables, no episodes). Every row stays, and the search index
        // is not filled twice.
        for (version, dropped) in [(9, None), (7, Some("episodes"))] {
            let dir = tempfile::tempdir().unwrap();
            {
                let store = DoppelStore::new(dir.path());
                let said = ThreadMessage {
                    role: ThreadRole::User,
                    ..message("the parser crashes")
                };
                store.append_thread("p", said).unwrap();
                store.open_duty("p", duty_row("ci:build"), 5).unwrap();
            }
            {
                let conn = raw(dir.path());
                if let Some(table) = dropped {
                    conn.execute_batch(&format!("DROP TABLE {table};")).unwrap();
                }
                conn.pragma_update(None, "user_version", version).unwrap();
                conn.pragma_update(None, "application_id", 0).unwrap();
            }
            let store = DoppelStore::new(dir.path());
            assert_eq!(seqs(&store.read_thread("p", 10)), vec![1], "{version}");
            assert_eq!(store.duties("p", DutyFilter::Live).len(), 1, "{version}");
            assert_eq!(store.search_thread("p", "parser", 10).len(), 1, "{version}");
            store.append_episode("p", &episode("dismiss")).unwrap();
            assert!(names_starting(dir.path(), "doppel.db.bad-").is_empty());
            let conn = raw(dir.path());
            assert_eq!(schema(&conn), (MIGRATIONS.len() as i64, SCHEMA_MARK));
            assert!(missing_tables(&conn).is_empty(), "{version}");
        }

        // Its 3: the released tables with two of the new columns, rows with
        // a credential in them, and no search index yet. The same number as
        // migration 3 today; only the mark tells them apart.
        let dir = tempfile::tempdir().unwrap();
        v2_database(dir.path());
        {
            let conn = raw(dir.path());
            conn.execute_batch(
                "ALTER TABLE thread ADD COLUMN reply_to INTEGER;
                 ALTER TABLE journal ADD COLUMN author TEXT;",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 3).unwrap();
        }
        let store = DoppelStore::new(dir.path());
        let thread = store.read_thread("p", 10);
        assert_eq!(seqs(&thread), vec![1, 2]);
        assert!(!thread[0].text.contains(KEY), "{}", thread[0].text);
        assert_eq!(store.search_thread("p", "key", 10).len(), 1);
        assert!(
            store
                .search_thread("p", "abcdefghijklmnop1234", 10)
                .is_empty()
        );
        let conn = raw(dir.path());
        assert_eq!(schema(&conn), (MIGRATIONS.len() as i64, SCHEMA_MARK));
        assert!(missing_tables(&conn).is_empty());
        let scopes: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM thread WHERE scope = 'project'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(scopes, 3);

        // Opening it again changes nothing.
        let before = snapshot(&conn);
        drop(store);
        let again = DoppelStore::new(dir.path());
        assert_eq!(again.read_thread("p", 10), thread);
        assert_eq!(snapshot(&conn), before);
    }

    fn duty_row(subject: &str) -> NewDuty {
        NewDuty {
            kind: DutyKind::Condition,
            subject: subject.into(),
            title: "CI is red".into(),
            ..NewDuty::default()
        }
    }

    #[test]
    fn forget_adopt_and_has_data_cover_duties() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        // A project whose only data is a duty has data: it is adopted.
        store.open_duty("old", duty_row("ci:build"), 1).unwrap();
        store
            .note_removed("old", Path::new("/work/app"), 10)
            .unwrap();
        let adopted = store
            .adopt_removed(Path::new("/work/app"), "new", &[])
            .unwrap();
        assert_eq!(adopted.as_deref(), Some("old"));
        assert_eq!(store.duties("new", DutyFilter::Live).len(), 1);
        assert!(store.duties("old", DutyFilter::All).is_empty());
        // A retired slug takes no new duty.
        assert!(store.open_duty("old", duty_row("ci:x"), 2).is_err());
        // Forgetting the project clears its duties.
        store.forget("new");
        assert!(store.duties("new", DutyFilter::All).is_empty());
        assert_eq!(count(&raw(dir.path()), "duties", "new"), 0);
    }

    fn effect(ord: u32) -> MessageEffect {
        MessageEffect {
            ord,
            ..MessageEffect::new(
                0,
                Effect::Instruction {
                    text: format!("rule {ord}"),
                    watch: None,
                    lean: Lean::Less,
                    scope: MessageScope::Project,
                    global_hint: false,
                    rule_id: None,
                },
                EffectState::Applied,
                1,
            )
        }
    }

    fn receipt(text: &str, ords: &[u32]) -> ReceiptRow {
        ReceiptRow {
            message: ThreadMessage {
                role: ThreadRole::Doppel,
                reply_to: Some(2),
                reply_certainty: Some(ReplyCertainty::Explicit),
                ..message(text)
            },
            ords: ords.to_vec(),
        }
    }

    fn turn(
        message_seq: u64,
        ledger: Option<&Ledger>,
        effects: Vec<MessageEffect>,
        receipts: Vec<ReceiptRow>,
    ) -> TurnWrite<'_> {
        TurnWrite {
            message_seq,
            ledger,
            effects,
            receipts,
            ingest: None,
        }
    }

    /// Everything a turn could have written, for "nothing changed".
    fn turn_state(
        store: &DoppelStore,
        dir: &Path,
        slug: &str,
    ) -> (Ledger, Vec<ThreadMessage>, i64) {
        (
            store.load_ledger(slug),
            store.read_thread(slug, 100),
            count(&raw(dir), "message_effects", slug),
        )
    }

    /// The developer's message 1 in project `p`, and a ledger with one card
    /// more than the stored one.
    fn chat_setup(store: &DoppelStore) -> Ledger {
        store
            .append_thread(
                "p",
                ThreadMessage {
                    role: ThreadRole::User,
                    ..message("stop flagging lint, and look at the parser")
                },
            )
            .unwrap();
        store.save_ledger("p", &Ledger::default()).unwrap();
        Ledger {
            items: vec![item("ab12cd")],
            ..Ledger::default()
        }
    }

    #[test]
    fn a_turn_commits_its_change_effects_and_receipt_together() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let changed = chat_setup(&store);
        let written = store
            .commit_turn(
                "p",
                turn(
                    1,
                    Some(&changed),
                    vec![effect(0), effect(1)],
                    vec![
                        receipt(
                            "Noted for p: \"rule 0\"\nAdded a card: title ab12cd",
                            &[0, 1],
                        ),
                        ReceiptRow {
                            message: ThreadMessage {
                                role: ThreadRole::Event,
                                item_id: Some("ab12cd".into()),
                                ..message("New: title ab12cd")
                            },
                            ords: Vec::new(),
                        },
                        receipt(&format!("Done, {KEY}"), &[]),
                    ],
                ),
            )
            .unwrap();
        let TurnWritten::Now { effects, receipts } = written else {
            panic!("not written");
        };
        // The card is in the ledger.
        assert_eq!(store.load_ledger("p"), changed);
        // Receipt, "New:" row, reply, in that order, after the message.
        let thread = store.read_thread("p", 10);
        assert_eq!(seqs(&thread), vec![1, 2, 3, 4]);
        assert_eq!(thread[1..].to_vec(), receipts);
        assert!(thread[1].text.starts_with("Noted for p"));
        assert_eq!(thread[2].text, "New: title ab12cd");
        // Rows are redacted before they are written.
        assert!(thread[3].text.starts_with("Done, ") && !thread[3].text.contains(KEY));
        // Both effects link to the receipt, as stored.
        assert!(
            effects
                .iter()
                .all(|e| e.receipt_seq == Some(2) && e.message_seq == 1)
        );
        assert_eq!(store.effects_for("p", 1), effects);
        let kinds: Vec<(String, String, Option<i64>, i64)> = raw(dir.path())
            .prepare(
                "SELECT kind, state, receipt_seq, pending_write FROM message_effects
                 WHERE project = 'p' ORDER BY ord",
            )
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            kinds,
            vec![
                ("instruction".into(), "applied".into(), Some(2), 0),
                ("instruction".into(), "applied".into(), Some(2), 0),
            ]
        );
    }

    /// Two effects with one key: the insert fails after the ledger, the
    /// rows and the first effect were written.
    fn failing_turn(changed: &Ledger) -> TurnWrite<'_> {
        turn(
            1,
            Some(changed),
            vec![effect(0), effect(0)],
            vec![receipt("Noted.", &[0]), receipt("Here is why.", &[])],
        )
    }

    #[test]
    fn a_failed_commit_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let changed = chat_setup(&store);
        let before = turn_state(&store, dir.path(), "p");
        assert!(store.commit_turn("p", failing_turn(&changed)).is_err());
        // The ledger, the thread and the effects are exactly as before.
        assert_eq!(turn_state(&store, dir.path(), "p"), before);
        assert!(store.effects_for("p", 1).is_empty());
    }

    #[test]
    fn a_receipt_is_never_without_its_links() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let changed = chat_setup(&store);
        assert!(store.commit_turn("p", failing_turn(&changed)).is_err());
        // No receipt row was left without the effects it reports.
        assert_eq!(seqs(&store.read_thread("p", 10)), vec![1]);
        // A good turn leaves every listed effect linked.
        let TurnWritten::Now { effects, receipts } = store
            .commit_turn(
                "p",
                turn(
                    1,
                    Some(&changed),
                    vec![effect(0), effect(1), effect(2)],
                    vec![receipt("Noted.", &[0, 2]), receipt("And this.", &[1])],
                ),
            )
            .unwrap()
        else {
            panic!("not written");
        };
        let links: Vec<Option<u64>> = effects.iter().map(|e| e.receipt_seq).collect();
        assert_eq!(
            links,
            vec![
                Some(receipts[0].seq),
                Some(receipts[1].seq),
                Some(receipts[0].seq)
            ]
        );
        assert_eq!(store.effects_for("p", 1), effects);
    }

    #[test]
    fn a_message_is_never_applied_twice() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let changed = chat_setup(&store);
        let write = || {
            turn(
                1,
                Some(&changed),
                vec![effect(0), effect(1)],
                vec![receipt("Noted.", &[0, 1])],
            )
        };
        assert!(matches!(
            store.commit_turn("p", write()).unwrap(),
            TurnWritten::Now { .. }
        ));
        assert_eq!(
            store.commit_turn("p", write()).unwrap(),
            TurnWritten::Already
        );
        assert_eq!(store.load_ledger("p").items.len(), 1);
        assert_eq!(seqs(&store.read_thread("p", 10)), vec![1, 2]);
        assert_eq!(store.effects_for("p", 1).len(), 2);
        // Another message is its own turn.
        assert!(matches!(
            store
                .commit_turn(
                    "p",
                    turn(2, None, vec![effect(0)], vec![receipt("Ok.", &[0])])
                )
                .unwrap(),
            TurnWritten::Now { .. }
        ));
    }

    #[test]
    fn settling_a_write_twice_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        chat_setup(&store);
        let owed = |ord| MessageEffect {
            pending_write: true,
            before: Some(serde_json::json!({"p": "auto"})),
            after: Some(serde_json::json!({"p": "ask"})),
            ..effect(ord)
        };
        let TurnWritten::Now { receipts, .. } = store
            .commit_turn(
                "p",
                turn(
                    1,
                    None,
                    vec![owed(0), owed(1)],
                    vec![receipt("Noted twice.", &[0, 1]), receipt("Reply.", &[])],
                ),
            )
            .unwrap()
        else {
            panic!("not written");
        };
        let pending = store.pending_writes_all();
        assert_eq!(pending.len(), 2);
        assert!(
            pending
                .iter()
                .all(|(slug, e)| slug == "p" && e.pending_write)
        );

        // Done: the flag goes; a second settle is a no-op.
        store.settle_write("p", 1, 0, None).unwrap();
        let after_first = store.effects_for("p", 1);
        assert!(!after_first[0].pending_write);
        assert_eq!(after_first[0].state, EffectState::Applied);
        store
            .settle_write("p", 1, 0, Some(("late".into(), message("late"))))
            .unwrap();
        assert_eq!(store.effects_for("p", 1), after_first);

        // Failed: the effect says so, its receipt is rewritten in place.
        let corrected = ThreadMessage {
            text: format!("I could not save that (disk full, {KEY})."),
            ..receipts[0].clone()
        };
        store
            .settle_write("p", 1, 1, Some(("disk full".into(), corrected)))
            .unwrap();
        let failed = &store.effects_for("p", 1)[1];
        assert_eq!(failed.state, EffectState::Failed);
        assert_eq!(failed.note.as_deref(), Some("disk full"));
        assert!(!failed.pending_write);
        let thread = store.read_thread("p", 10);
        assert_eq!(seqs(&thread), vec![1, 2, 3], "no row was added");
        assert!(
            thread[1]
                .text
                .starts_with("I could not save that (disk full, ")
        );
        assert!(!thread[1].text.contains(KEY));
        assert_eq!(thread[1].reply_to, Some(2));
        assert_eq!(thread[2].text, "Reply.");
        assert!(store.pending_writes_all().is_empty());
        let flags: i64 = raw(dir.path())
            .query_row(
                "SELECT COUNT(*) FROM message_effects WHERE pending_write = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(flags, 0);
    }

    #[test]
    fn reply_binding_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let written = store
            .append_thread(
                "p",
                ThreadMessage {
                    role: ThreadRole::Doppel,
                    reply_to: Some(4),
                    reply_certainty: Some(ReplyCertainty::Probable),
                    run_id: Some("r1".into()),
                    ..message("Done.")
                },
            )
            .unwrap();
        assert_eq!(store.read_thread("p", 1), vec![written.clone()]);
        assert_eq!(store.thread_message("p", written.seq), Some(written));
        let columns: (Option<i64>, Option<String>, Option<String>) = raw(dir.path())
            .query_row(
                "SELECT reply_to, reply_certainty, run_id FROM thread WHERE project = 'p'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            columns,
            (Some(4), Some("probable".into()), Some("r1".into()))
        );
    }

    #[test]
    fn thread_message_reads_one_row_by_seq() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        for t in ["one", "two", "three"] {
            store.append_thread("p", message(t)).unwrap();
        }
        store.append_thread("q", message("elsewhere")).unwrap();
        assert_eq!(store.thread_message("p", 2).unwrap().text, "two");
        assert_eq!(store.thread_message("q", 1).unwrap().text, "elsewhere");
        assert_eq!(store.thread_message("p", 9), None);
        assert_eq!(store.thread_message("other", 1), None);
    }

    fn typed(at_ms: u64, text: &str) -> JournalEntry {
        JournalEntry {
            at_ms,
            author: Some(PromptAuthor::Typed),
            ..entry(text)
        }
    }

    fn fact(at_ms: u64, text: &str) -> JournalEntry {
        JournalEntry {
            at_ms,
            kind: JournalKind::Fact,
            session: "ci".into(),
            ..entry(text)
        }
    }

    fn kinds(store: &DoppelStore) -> (usize, usize) {
        let all = store.read_journal("p");
        let typed = all
            .iter()
            .filter(|e| e.author == Some(PromptAuthor::Typed))
            .count();
        (typed, all.len() - typed)
    }

    #[test]
    fn typed_prompts_outlive_watch_chatter() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let now = 40 * DAY_MS;
        for i in 0..5 {
            store
                .append_journal("p", typed(now - DAY_MS, &format!("prompt {i}")))
                .unwrap();
        }
        // Enough reports for the rest to be trimmed three times, the last
        // trim on the last append.
        let reports = JOURNAL_KEEP + JOURNAL_SLACK + 1 + 2 * (JOURNAL_SLACK + 1);
        for i in 0..reports {
            store
                .append_journal("p", fact(now, &i.to_string()))
                .unwrap();
        }
        assert_eq!(kinds(&store), (5, JOURNAL_KEEP));
        let all = store.read_journal("p");
        assert!(all[..5].iter().all(|e| e.text.starts_with("prompt ")));
        // Sequence numbers still only grow.
        assert!(all.windows(2).all(|w| w[1].seq > w[0].seq));
    }

    #[test]
    fn typed_prompts_go_after_120_days_or_past_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let start = 10 * DAY_MS;
        for i in 0..3 {
            store
                .append_journal("p", typed(start, &format!("old {i}")))
                .unwrap();
        }
        // 120 days later they count with the rest, and go with the oldest.
        let later = start + TYPED_PROMPT_KEEP_MS + DAY_MS;
        for i in 0..=JOURNAL_KEEP + JOURNAL_SLACK - 3 {
            store
                .append_journal("p", fact(later, &i.to_string()))
                .unwrap();
        }
        assert_eq!(kinds(&store), (0, JOURNAL_KEEP));

        // However recent, no more than the cap are kept: the newest.
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let total = TYPED_PROMPTS_MAX + 5;
        for i in 0..total {
            store
                .append_journal("p", typed(start, &format!("p{i}")))
                .unwrap();
        }
        let all = store.read_journal("p");
        assert_eq!(all.len(), TYPED_PROMPTS_MAX);
        assert_eq!(all[0].text, "p5");
        assert_eq!(all.last().unwrap().text, format!("p{}", total - 1));
    }

    #[test]
    fn hostile_slug_stays_inside_root() {
        let store = DoppelStore::new("/tmp/doppel");
        assert_eq!(
            store.project_dir("../../etc"),
            PathBuf::from("/tmp/doppel/______etc")
        );
    }

    /// Writes the three legacy files for project `p`; returns its ledger.
    fn write_legacy(root: &Path) -> Ledger {
        let pdir = root.join("p");
        fs::create_dir_all(&pdir).unwrap();
        let ledger = Ledger {
            items: vec![item("i1"), item("i2")],
            runs: vec![run(1), run(2)],
            paused: true,
            journal_cursor: 2,
            ..Ledger::default()
        };
        fs::write(
            pdir.join(LEGACY_LEDGER),
            serde_json::to_vec_pretty(&ledger).unwrap(),
        )
        .unwrap();
        let journal: Vec<JournalEntry> = (1..=3)
            .map(|seq| JournalEntry {
                seq,
                ..entry(&format!("j{seq}"))
            })
            .collect();
        write_jsonl(&pdir.join(LEGACY_JOURNAL), &journal);
        let thread: Vec<ThreadMessage> = (1..=2)
            .map(|seq| ThreadMessage {
                seq,
                role: ThreadRole::User,
                ..message(&format!("t{seq}"))
            })
            .collect();
        write_jsonl(&pdir.join(LEGACY_THREAD), &thread);
        ledger
    }

    #[test]
    fn legacy_files_are_imported_and_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = write_legacy(dir.path());
        let pdir = dir.path().join("p");
        let store = DoppelStore::new(dir.path());

        assert_eq!(store.load_ledger("p"), ledger);
        let unread = store.journal_since("p", ledger.journal_cursor);
        assert_eq!(
            unread
                .iter()
                .map(|e| (e.seq, e.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(3, "j3")]
        );
        assert_eq!(seqs(&store.read_thread("p", 10)), vec![1, 2]);
        for name in [LEGACY_LEDGER, LEGACY_JOURNAL, LEGACY_THREAD] {
            assert!(!pdir.join(name).exists(), "{name} still in place");
            assert!(pdir.join(format!("{name}.imported")).is_file());
        }
        // New rows continue the imported sequences.
        assert_eq!(store.append_journal("p", entry("j4")).unwrap().seq, 4);
        assert_eq!(store.append_thread("p", message("t3")).unwrap().seq, 3);
    }

    #[test]
    fn legacy_import_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = write_legacy(dir.path());
        let pdir = dir.path().join("p");
        assert_eq!(DoppelStore::new(dir.path()).read_journal("p").len(), 3);

        // As if raum died between the commit and the renames.
        for name in [LEGACY_LEDGER, LEGACY_JOURNAL, LEGACY_THREAD] {
            fs::copy(pdir.join(format!("{name}.imported")), pdir.join(name)).unwrap();
        }
        let store = DoppelStore::new(dir.path());
        assert_eq!(seqs(&store.read_journal("p")), vec![1, 2, 3]);
        assert_eq!(seqs(&store.read_thread("p", 10)), vec![1, 2]);
        assert_eq!(store.load_ledger("p"), ledger);
        for name in [LEGACY_LEDGER, LEGACY_JOURNAL, LEGACY_THREAD] {
            assert!(!pdir.join(name).exists());
            // The second copy is set aside next to the first, not over it.
            assert_eq!(names_starting(&pdir, &format!("{name}.imported")).len(), 2);
        }
    }

    #[test]
    fn failed_import_writes_nothing_and_is_retried() {
        let dir = tempfile::tempdir().unwrap();
        write_legacy(dir.path());
        let pdir = dir.path().join("p");
        // A thread "file" that cannot be read fails the import part way.
        fs::remove_file(pdir.join(LEGACY_THREAD)).unwrap();
        fs::create_dir(pdir.join(LEGACY_THREAD)).unwrap();
        let store = DoppelStore::new(dir.path());

        assert!(store.append_journal("p", entry("new")).is_err());
        let conn = raw(dir.path());
        for table in ["ledger", "ledger_items", "journal", "legacy_import"] {
            assert_eq!(count(&conn, table, "p"), 0, "{table} has rows");
        }
        assert!(pdir.join(LEGACY_LEDGER).is_file());
        assert!(pdir.join(LEGACY_JOURNAL).is_file());

        fs::remove_dir(pdir.join(LEGACY_THREAD)).unwrap();
        assert_eq!(seqs(&store.read_journal("p")), vec![1, 2, 3]);
        assert!(store.load_ledger("p").paused);
    }

    #[test]
    fn corrupt_legacy_ledger_is_set_aside_and_the_rest_imported() {
        let dir = tempfile::tempdir().unwrap();
        write_legacy(dir.path());
        let pdir = dir.path().join("p");
        fs::write(pdir.join(LEGACY_LEDGER), "{not json").unwrap();
        let store = DoppelStore::new(dir.path());

        assert_eq!(store.load_ledger("p"), Ledger::default());
        assert_eq!(
            fs::read_to_string(pdir.join("ledger.json.corrupt")).unwrap(),
            "{not json"
        );
        assert_eq!(store.read_journal("p").len(), 3);
    }

    #[test]
    fn forget_removes_every_row_of_one_project() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let ledger = Ledger {
            items: vec![item("a")],
            runs: vec![run(1)],
            ..Ledger::default()
        };
        for slug in ["p", "q"] {
            store.save_ledger(slug, &ledger).unwrap();
            store.append_journal(slug, entry("e")).unwrap();
            store.append_thread(slug, message("m")).unwrap();
            store.open_duty(slug, duty_row("ci:build"), 1).unwrap();
            store.append_episode(slug, &episode("dismiss")).unwrap();
        }
        fs::create_dir_all(store.project_dir("p").join("runs").join("1")).unwrap();

        store.forget("p");
        let conn = raw(dir.path());
        for table in project_tables() {
            assert_eq!(count(&conn, table, "p"), 0, "{table} still has rows for p");
        }
        assert!(!store.project_dir("p").exists());
        assert_eq!(store.load_ledger("p"), Ledger::default());
        assert!(store.read_journal("p").is_empty());
        assert!(store.read_thread("p", 10).is_empty());
        assert_eq!(store.append_journal("p", entry("again")).unwrap().seq, 1);
        // The other project is untouched.
        assert_eq!(store.load_ledger("q"), ledger);
        assert_eq!(store.read_journal("q").len(), 1);
        assert_eq!(store.read_thread("q", 10).len(), 1);
        assert_eq!(store.duties("q", DutyFilter::All).len(), 1);
        assert_eq!(store.episodes_since("q", 0, &[], 10).len(), 1);
    }

    fn episode(verdict: &str) -> Episode {
        Episode {
            at_ms: 5,
            subject: Some("a".into()),
            text: "Fix the flaky parser test".into(),
            verdict: Some(verdict.into()),
            ..Episode::default()
        }
    }

    fn full_ledger() -> Ledger {
        Ledger {
            items: vec![item("a")],
            runs: vec![run(1)],
            paused: true,
            ..Ledger::default()
        }
    }

    /// A project with data in every place, then removed.
    fn removed(store: &DoppelStore, slug: &str, root: &str, at: u64) -> Ledger {
        let ledger = full_ledger();
        store.save_ledger(slug, &ledger).unwrap();
        store.append_journal(slug, entry(slug)).unwrap();
        store.append_thread(slug, message(slug)).unwrap();
        store.open_duty(slug, duty_row("ci:build"), 1).unwrap();
        store.append_episode(slug, &episode(slug)).unwrap();
        fs::create_dir_all(store.project_dir(slug).join("runs")).unwrap();
        fs::write(store.project_dir(slug).join("sources.json"), "{}").unwrap();
        store.note_removed(slug, Path::new(root), at).unwrap();
        ledger
    }

    #[test]
    fn a_re_added_project_adopts_its_removed_data() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let ledger = removed(&store, "old", "/work/app", 10);
        // A read of the new slug before registering leaves only a marker.
        assert_eq!(store.load_ledger("new"), Ledger::default());

        let adopted = store
            .adopt_removed(Path::new("/work/app"), "new", &[])
            .unwrap();
        assert_eq!(adopted.as_deref(), Some("old"));
        assert_eq!(store.load_ledger("new"), ledger);
        assert_eq!(store.read_journal("new")[0].text, "old");
        assert_eq!(store.read_thread("new", 10)[0].text, "old");
        let episodes = store.episodes_since("new", 0, &[], 10);
        assert_eq!(episodes.len(), 1);
        assert_eq!(episodes[0].verdict.as_deref(), Some("old"));
        // Its directory moved along, without the run scratch space.
        assert!(!store.project_dir("old").exists());
        assert_eq!(
            fs::read_to_string(store.project_dir("new").join("sources.json")).unwrap(),
            "{}"
        );
        assert!(!store.project_dir("new").join("runs").exists());
        // Nothing is left under the old slug, and nothing more is adopted.
        let conn = raw(dir.path());
        for table in project_tables() {
            assert_eq!(count(&conn, table, "old"), 0, "{table}");
        }
        assert_eq!(
            store
                .adopt_removed(Path::new("/work/app"), "newer", &[])
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_retired_slug_takes_no_more_writes() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let ledger = removed(&store, "old", "/work/app", 10);
        store
            .adopt_removed(Path::new("/work/app"), "new", &[])
            .unwrap();

        // A run of the removed project that finishes late.
        assert!(store.save_ledger("old", &Ledger::default()).is_err());
        assert!(store.append_journal("old", entry("late")).is_err());
        assert!(store.append_thread("old", message("late")).is_err());
        assert_eq!(store.load_ledger("old"), Ledger::default());
        assert!(store.read_journal("old").is_empty());
        let conn = raw(dir.path());
        for table in project_tables() {
            assert_eq!(count(&conn, table, "old"), 0, "{table}");
        }
        // Removing it again does not bring it back.
        store
            .note_removed("old", Path::new("/work/app"), 20)
            .unwrap();
        assert!(store.save_ledger("old", &Ledger::default()).is_err());
        // The new slug is untouched.
        assert_eq!(store.load_ledger("new"), ledger);
        assert_eq!(store.read_journal("new").len(), 1);
    }

    #[test]
    fn only_the_same_root_unregistered_and_newest_is_adopted() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        removed(&store, "elsewhere", "/work/other", 50);
        assert_eq!(
            store
                .adopt_removed(Path::new("/work/app"), "new", &[])
                .unwrap(),
            None
        );

        removed(&store, "still-here", "/work/app", 40);
        removed(&store, "older", "/work/app", 10);
        removed(&store, "newer", "/work/app", 30);
        let registered = vec!["still-here".to_string()];
        let adopted = store
            .adopt_removed(Path::new("/work/app"), "new", &registered)
            .unwrap();
        assert_eq!(adopted.as_deref(), Some("newer"));
        assert_eq!(store.read_journal("new")[0].text, "newer");
        // The older predecessor keeps its rows but is retired with it; the
        // registered one and the other root are left alone.
        assert_eq!(store.read_journal("older").len(), 1);
        assert!(store.append_journal("older", entry("late")).is_err());
        assert!(store.append_journal("still-here", entry("ok")).is_ok());
        assert_eq!(
            store
                .adopt_removed(Path::new("/work/other"), "other2", &[])
                .unwrap()
                .as_deref(),
            Some("elsewhere")
        );
    }

    #[test]
    fn a_slug_with_data_of_its_own_adopts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let ledger = removed(&store, "old", "/work/app", 10);
        store.append_journal("new", entry("mine")).unwrap();
        assert_eq!(
            store
                .adopt_removed(Path::new("/work/app"), "new", &[])
                .unwrap(),
            None
        );
        assert_eq!(store.read_journal("new").len(), 1);
        assert_eq!(store.load_ledger("old"), ledger);

        // A registration that failed after adopting leaves the data
        // adoptable by the next attempt.
        let adopted = store
            .adopt_removed(Path::new("/work/app"), "next", &[])
            .unwrap();
        assert_eq!(adopted.as_deref(), Some("old"));
        store
            .note_removed("next", Path::new("/work/app"), 20)
            .unwrap();
        let adopted = store
            .adopt_removed(Path::new("/work/app"), "last", &[])
            .unwrap();
        assert_eq!(adopted.as_deref(), Some("next"));
        assert_eq!(store.load_ledger("last"), ledger);
    }

    #[test]
    fn corrupt_database_is_quarantined_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let garbage = b"this is not an SQLite database, only some bytes".repeat(20);
        fs::write(dir.path().join(DB_FILE), &garbage).unwrap();
        let store = DoppelStore::new(dir.path());

        assert_eq!(store.load_ledger("p"), Ledger::default());
        let ledger = Ledger {
            paused: true,
            ..Ledger::default()
        };
        store.save_ledger("p", &ledger).unwrap();
        assert_eq!(store.load_ledger("p"), ledger);
        let aside = names_starting(dir.path(), "doppel.db.bad-");
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert_eq!(fs::read(dir.path().join(&aside[0])).unwrap(), garbage);
    }

    #[test]
    fn concurrent_appends_from_two_threads_keep_every_entry() {
        let dir = tempfile::tempdir().unwrap();
        let shared = DoppelStore::new(dir.path());
        // A second store has a connection of its own.
        let separate = DoppelStore::new(dir.path());
        shared.read_journal("p");
        separate.read_journal("p");
        let per_thread = 150;
        let handles: Vec<_> = [shared.clone(), shared.clone(), separate]
            .into_iter()
            .enumerate()
            .map(|(t, store)| {
                std::thread::spawn(move || {
                    for i in 0..per_thread {
                        store
                            .append_journal("p", entry(&format!("{t}-{i}")))
                            .unwrap();
                        store
                            .append_thread("p", message(&format!("{t}-{i}")))
                            .unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let journal = shared.read_journal("p");
        assert_eq!(
            seqs(&journal),
            (1..=3 * per_thread as u64).collect::<Vec<_>>()
        );
        let texts: HashSet<&str> = journal.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts.len(), 3 * per_thread);
        let thread = shared.read_thread("p", usize::MAX);
        assert_eq!(
            seqs(&thread),
            (1..=3 * per_thread as u64).collect::<Vec<_>>()
        );
    }
}
