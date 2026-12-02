//! OpenCode usage reader.
//!
//! OpenCode keeps its state under `$XDG_DATA_HOME/opencode`
//! (`~/.local/share/opencode`, on macOS too). Two layouts exist, both verified
//! on a real machine:
//!
//! * **SQLite** (`opencode.db`, OpenCode 1.x): table `message(id, session_id,
//!   time_created, time_updated, data)` with the message JSON in `data`, and
//!   `session(id, directory, …)`.
//! * **Legacy JSON files** (older versions, and left behind after the
//!   migration): `storage/message/<session-id>/<message-id>.json`, sessions in
//!   `storage/session/<project-id>/<session-id>.json`.
//!
//! An assistant message carries `tokens: {input, output, reasoning,
//! cache: {read, write}}` (input *excludes* cache reads, output *excludes*
//! reasoning), `cost` in USD as OpenCode computed it, `modelID`,
//! `providerID`, `path.cwd` and `time.created` (unix ms). Because OpenCode
//! records the cost itself, these records are never re-priced. Messages that
//! exist in both layouts are counted once (keyed by message id).
//!
//! Both sources are opened strictly read-only.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use serde_json::Value;
use tracing::debug;

use super::scan::SourceMeta;
use super::time::system_time_ms;
use super::types::{ContextFill, Usage};

/// One OpenCode record with its session, directory and provider.
pub(crate) type Record = (SourceMeta, Usage, Option<Arc<str>>);

/// OpenCode's cached provider/model catalog supplies default context window
/// sizes. Reload it only when the file changes. Local model overrides can
/// differ, so a percentage from this cache is always an estimate.
#[derive(Debug, Default)]
pub(crate) struct ModelCatalog {
    signature: Option<(u64, SystemTime)>,
    providers: HashMap<String, CatalogProvider>,
}

#[derive(Debug, Deserialize)]
struct CatalogProvider {
    #[serde(default)]
    models: HashMap<String, CatalogModel>,
}

#[derive(Debug, Deserialize)]
struct CatalogModel {
    limit: Option<CatalogLimit>,
}

#[derive(Debug, Deserialize)]
struct CatalogLimit {
    context: Option<u64>,
}

impl ModelCatalog {
    pub(crate) fn refresh(&mut self, path: &Path) {
        let signature = std::fs::metadata(path)
            .and_then(|m| Ok((m.len(), m.modified()?)))
            .ok();
        if signature == self.signature {
            return;
        }
        self.providers = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        self.signature = signature;
    }

    pub(crate) fn context(&self, usage: &Usage, provider: Option<&str>) -> Option<ContextFill> {
        let window = self
            .providers
            .get(provider?)?
            .models
            .get(usage.model.as_deref()?)?
            .limit
            .as_ref()?
            .context
            .filter(|&window| window > 0)?;
        // Same per-message total as the OpenCode TUI, including cache and reasoning.
        let used = usage.total_tokens();
        Some(ContextFill {
            used_tokens: used,
            window_tokens: window,
            used_percent: used as f64 / window as f64 * 100.0,
            estimated: true,
            observed_at_ms: usage.timestamp_ms,
        })
    }
}

fn u64_at(v: &Value, pointer: &str) -> u64 {
    v.pointer(pointer).map_or(0, |n| {
        n.as_u64()
            .or_else(|| n.as_f64().filter(|f| *f > 0.0).map(|f| f as u64))
            .unwrap_or(0)
    })
}

/// What a message's surroundings know about it. In the SQLite layout the id
/// and session id live in table columns, not in the `data` JSON; in the
/// legacy layout they are inside the JSON. `dir` is the session directory,
/// used when the message carries no `path`.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RowContext<'a> {
    pub id: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub dir: Option<&'a str>,
}

/// Convert one OpenCode message JSON into a usage record. `None` for user
/// messages and assistant messages that used no tokens (still streaming,
/// aborted before the first token).
pub(crate) fn message_record(v: &Value, row: RowContext<'_>) -> Option<Record> {
    if v.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    let ts = v.pointer("/time/created").and_then(Value::as_i64)?;
    let usage = Usage {
        timestamp_ms: ts,
        model: v.get("modelID").and_then(Value::as_str).map(Arc::from),
        input_tokens: u64_at(v, "/tokens/input"),
        output_tokens: u64_at(v, "/tokens/output") + u64_at(v, "/tokens/reasoning"),
        cache_read_tokens: u64_at(v, "/tokens/cache/read"),
        cache_write_tokens: u64_at(v, "/tokens/cache/write"),
        cache_write_1h_tokens: 0,
        cost_usd: v
            .get("cost")
            .and_then(Value::as_f64)
            .filter(|c| c.is_finite() && *c >= 0.0),
        dedupe_key: v.get("id").and_then(Value::as_str).or(row.id).map(|id| {
            let mut h = std::hash::DefaultHasher::new();
            "opencode".hash(&mut h);
            id.hash(&mut h);
            h.finish()
        }),
    };
    if usage.total_tokens() == 0 {
        return None;
    }
    let cwd = v
        .pointer("/path/cwd")
        .or_else(|| v.pointer("/path/root"))
        .and_then(Value::as_str)
        .or(row.dir);
    let meta = SourceMeta {
        session_id: v
            .get("sessionID")
            .and_then(Value::as_str)
            .or(row.session_id)
            .map(Arc::from),
        cwd: cwd.map(Arc::from),
    };
    let provider = v.get("providerID").and_then(Value::as_str).map(Arc::from);
    Some((meta, usage, provider))
}

/// Which rows to pull from the database.
#[derive(Debug, Clone, Copy)]
pub(crate) enum DbFilter<'a> {
    /// Every message created at or after this unix-ms instant.
    Since(i64),
    /// Every message of one session.
    Session(&'a str),
}

/// Read assistant messages from `opencode.db`. Any failure (locked, schema
/// changed, not a database) degrades to an empty list.
pub(crate) fn read_db(db: &Path, filter: DbFilter<'_>) -> Vec<Record> {
    match try_read_db(db, filter) {
        Ok(records) => records,
        Err(e) => {
            debug!(path = %db.display(), error = %e, "opencode usage: database read failed");
            Vec::new()
        }
    }
}

/// `(id, session_id, data, session directory)`.
type DbRow = (String, String, String, Option<String>);

fn try_read_db(db: &Path, filter: DbFilter<'_>) -> rusqlite::Result<Vec<Record>> {
    use rusqlite::{Connection, OpenFlags};
    let conn = Connection::open_with_flags(
        db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(250))?;
    // `instr` keeps user messages (and their potentially large bodies) out
    // of the JSON parser without needing SQLite's JSON functions.
    let base = "SELECT m.id, m.session_id, m.data, s.directory FROM message m \
                LEFT JOIN session s ON s.id = m.session_id \
                WHERE instr(m.data, '\"role\":\"assistant\"') > 0";
    let mut out = Vec::new();
    let mut push = |row: DbRow| {
        let (id, session_id, data, dir) = row;
        if let Ok(v) = serde_json::from_str::<Value>(&data)
            && let Some(record) = message_record(
                &v,
                RowContext {
                    id: Some(&id),
                    session_id: Some(&session_id),
                    dir: dir.as_deref(),
                },
            )
        {
            out.push(record);
        }
    };
    let read_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<DbRow> {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
    };
    match filter {
        DbFilter::Since(since_ms) => {
            let mut stmt = conn.prepare(&format!("{base} AND m.time_created >= ?1"))?;
            for row in stmt.query_map([since_ms], read_row)?.flatten() {
                push(row);
            }
        }
        DbFilter::Session(id) => {
            let mut stmt = conn.prepare(&format!("{base} AND m.session_id = ?1"))?;
            for row in stmt.query_map([id], read_row)?.flatten() {
                push(row);
            }
        }
    }
    Ok(out)
}

/// `(len, mtime)` of the database and its write-ahead log: OpenCode writes
/// through the WAL, so the main file alone can sit unchanged for hours.
pub(crate) type DbSignature = [(u64, SystemTime); 2];

pub(crate) fn db_signature(db: &Path) -> Option<DbSignature> {
    let stat = |p: &Path| {
        std::fs::metadata(p)
            .ok()
            .map_or((0, SystemTime::UNIX_EPOCH), |m| {
                (m.len(), m.modified().unwrap_or(SystemTime::UNIX_EPOCH))
            })
    };
    let main = std::fs::metadata(db).ok()?;
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    Some([
        (
            main.len(),
            main.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        ),
        stat(Path::new(&wal)),
    ])
}

/// Session directory from the legacy `storage/session/<project>/<id>.json`.
fn legacy_session_dir(storage: &Path, session_id: &str) -> Option<String> {
    let projects = std::fs::read_dir(storage.join("session")).ok()?;
    for project in projects.flatten() {
        let path = project.path().join(format!("{session_id}.json"));
        if let Ok(raw) = std::fs::read(&path)
            && let Ok(v) = serde_json::from_slice::<Value>(&raw)
        {
            return v
                .get("directory")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    None
}

/// Incremental reader for the legacy JSON layout: one small file per message.
#[derive(Debug, Default)]
pub(crate) struct LegacyCache {
    /// message file → (mtime, parsed record)
    files: HashMap<PathBuf, (SystemTime, Option<Record>)>,
    session_dirs: HashMap<String, Option<String>>,
}

impl LegacyCache {
    /// Re-read message files touched since `horizon_ms`. Session directories
    /// whose own mtime predates the horizon are skipped without listing:
    /// OpenCode writes each message file with an atomic rename, which bumps
    /// the directory mtime.
    pub(crate) fn refresh(&mut self, storage: &Path, horizon_ms: i64) {
        let Ok(sessions) = std::fs::read_dir(storage.join("message")) else {
            self.files.clear();
            return;
        };
        let mut live: HashMap<PathBuf, (SystemTime, Option<Record>)> = HashMap::new();
        for session in sessions.flatten() {
            let Ok(meta) = session.metadata() else {
                continue;
            };
            if !meta.is_dir()
                || system_time_ms(meta.modified().unwrap_or(SystemTime::UNIX_EPOCH)) < horizon_ms
            {
                continue;
            }
            let session_id = session.file_name().to_string_lossy().into_owned();
            let Ok(messages) = std::fs::read_dir(session.path()) else {
                continue;
            };
            for msg in messages.flatten() {
                let path = msg.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let mtime = msg
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                if system_time_ms(mtime) < horizon_ms {
                    continue;
                }
                if let Some((cached_mtime, record)) = self.files.remove(&path)
                    && cached_mtime == mtime
                {
                    live.insert(path, (mtime, record));
                    continue;
                }
                let record = std::fs::read(&path)
                    .ok()
                    .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
                    .and_then(|v| {
                        let needs_dir =
                            v.pointer("/path/cwd").is_none() && v.pointer("/path/root").is_none();
                        let dir = if needs_dir {
                            self.session_dirs
                                .entry(session_id.clone())
                                .or_insert_with(|| legacy_session_dir(storage, &session_id))
                                .clone()
                        } else {
                            None
                        };
                        message_record(
                            &v,
                            RowContext {
                                session_id: Some(&session_id),
                                dir: dir.as_deref(),
                                ..RowContext::default()
                            },
                        )
                    });
                live.insert(path, (mtime, record));
            }
        }
        self.files = live;
    }

    pub(crate) fn records(&self) -> impl Iterator<Item = &Record> {
        self.files.values().filter_map(|(_, r)| r.as_ref())
    }
}

/// Every record of one session from the legacy layout.
pub(crate) fn read_legacy_session(storage: &Path, session_id: &str) -> Option<Vec<Record>> {
    let mut parts = Path::new(session_id).components();
    if !matches!(parts.next(), Some(Component::Normal(id)) if id == session_id)
        || parts.next().is_some()
    {
        return None;
    }
    let dir = storage.join("message").join(session_id);
    let entries = std::fs::read_dir(&dir).ok()?;
    let mut fallback: Option<Option<String>> = None;
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(v) = std::fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        else {
            continue;
        };
        let dir = fallback
            .get_or_insert_with(|| legacy_session_dir(storage, session_id))
            .clone();
        let row = RowContext {
            session_id: Some(session_id),
            dir: dir.as_deref(),
            ..RowContext::default()
        };
        if let Some(record) = message_record(&v, row) {
            out.push(record);
        }
    }
    Some(out)
}

/// Read the full history for one tracked chat. The database comes first
/// when callers deduplicate messages that also exist in the legacy layout.
pub(crate) fn session_records(data: &Path, id: &str) -> Option<Vec<Record>> {
    let db = data.join("opencode.db");
    let mut records = if db.is_file() {
        read_db(&db, DbFilter::Session(id))
    } else {
        Vec::new()
    };
    if let Some(legacy) = read_legacy_session(&data.join("storage"), id) {
        records.extend(legacy);
    } else if records.is_empty() {
        return None;
    }
    Some(records)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A real OpenCode 1.14 assistant message (`message.data`).
    pub(crate) const ASSISTANT: &str = r#"{"id":"msg_a1","sessionID":"ses_1","parentID":"msg_eeec","role":"assistant","mode":"build","agent":"build","path":{"cwd":"/Users/me/slides/.raum","root":"/Users/me/slides"},"cost":0.02221,"tokens":{"total":31485,"input":644,"output":121,"reasoning":0,"cache":{"write":0,"read":30720}},"modelID":"gpt-5.5","providerID":"github-copilot","time":{"created":1782122631588,"completed":1782122635117},"finish":"stop"}"#;
    pub(crate) const USER: &str = r#"{"id":"msg_u1","sessionID":"ses_1","role":"user","time":{"created":1782122630000},"agent":"build","model":{"providerID":"github-copilot","modelID":"gpt-5.5"}}"#;

    #[test]
    fn maps_tokens_and_keeps_reported_cost() {
        let v: Value = serde_json::from_str(ASSISTANT).unwrap();
        let (meta, usage, provider) = message_record(&v, RowContext::default()).unwrap();
        assert_eq!(usage.input_tokens, 644);
        assert_eq!(usage.output_tokens, 121);
        assert_eq!(usage.cache_read_tokens, 30_720);
        assert_eq!(usage.cache_write_tokens, 0);
        // Matches OpenCode's own `tokens.total`.
        assert_eq!(usage.total_tokens(), 31_485);
        assert_eq!(usage.cost_usd, Some(0.02221));
        assert_eq!(usage.model.as_deref(), Some("gpt-5.5"));
        assert_eq!(provider.as_deref(), Some("github-copilot"));
        assert_eq!(usage.timestamp_ms, 1_782_122_631_588);
        assert_eq!(meta.session_id.as_deref(), Some("ses_1"));
        assert_eq!(meta.cwd.as_deref(), Some("/Users/me/slides/.raum"));
    }

    #[test]
    fn reasoning_counts_as_output_and_users_are_skipped() {
        let mut v: Value = serde_json::from_str(ASSISTANT).unwrap();
        v["tokens"]["reasoning"] = Value::from(50);
        v.as_object_mut().unwrap().remove("path");
        let row = RowContext {
            dir: Some("/fallback"),
            ..RowContext::default()
        };
        let (meta, usage, _) = message_record(&v, row).unwrap();
        assert_eq!(usage.output_tokens, 171);
        assert_eq!(meta.cwd.as_deref(), Some("/fallback"));
        let user: Value = serde_json::from_str(USER).unwrap();
        assert!(message_record(&user, RowContext::default()).is_none());
    }

    pub(crate) fn write_db(
        path: &Path,
        rows: &[(&str, &str, i64, &str)],
        sessions: &[(&str, &str)],
    ) {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT NOT NULL);
             CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL,
                time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);",
        )
        .unwrap();
        for (id, dir) in sessions {
            conn.execute("INSERT INTO session VALUES (?1, ?2)", [id, dir])
                .unwrap();
        }
        for (id, session, created, data) in rows {
            conn.execute(
                "INSERT INTO message VALUES (?1, ?2, ?3, ?3, ?4)",
                rusqlite::params![id, session, created, data],
            )
            .unwrap();
        }
    }

    #[test]
    fn reads_the_sqlite_layout() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("opencode.db");
        // Real `message.data` carries neither `id` nor `sessionID` (they are
        // columns) — and older messages no `path` either.
        let no_path = ASSISTANT
            .replace(
                r#""path":{"cwd":"/Users/me/slides/.raum","root":"/Users/me/slides"},"#,
                "",
            )
            .replace(r#""id":"msg_a1","sessionID":"ses_1","#, "");
        let old = ASSISTANT
            .replace("msg_a1", "msg_old")
            .replace("1782122631588", "1000");
        write_db(
            &db,
            &[
                ("msg_a1", "ses_1", 1_782_122_631_588, &no_path),
                ("msg_u1", "ses_1", 1_782_122_630_000, USER),
                ("msg_old", "ses_2", 1000, &old),
            ],
            &[("ses_1", "/Users/me/slides")],
        );
        let recent = read_db(&db, DbFilter::Since(1_782_000_000_000));
        assert_eq!(recent.len(), 1);
        // Directory comes from the session table when the message lacks `path`,
        // id and session from the columns.
        assert_eq!(recent[0].0.cwd.as_deref(), Some("/Users/me/slides"));
        assert_eq!(recent[0].0.session_id.as_deref(), Some("ses_1"));
        assert!(recent[0].1.dedupe_key.is_some());
        // The same message in the legacy layout dedupes against the DB row.
        let legacy: Value = serde_json::from_str(ASSISTANT).unwrap();
        let (_, legacy_usage, _) = message_record(&legacy, RowContext::default()).unwrap();
        assert_eq!(legacy_usage.dedupe_key, recent[0].1.dedupe_key);
        assert_eq!(read_db(&db, DbFilter::Session("ses_2")).len(), 1);
        assert!(read_db(&db, DbFilter::Session("nope")).is_empty());
        assert!(db_signature(&db).is_some());
        // Not a database → empty, not a panic.
        let junk = dir.path().join("junk.db");
        std::fs::write(&junk, b"not sqlite").unwrap();
        assert!(read_db(&junk, DbFilter::Since(0)).is_empty());
    }

    #[test]
    fn reads_the_legacy_layout() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path();
        let msgs = storage.join("message").join("ses_1");
        std::fs::create_dir_all(&msgs).unwrap();
        std::fs::write(msgs.join("msg_a1.json"), ASSISTANT).unwrap();
        std::fs::write(msgs.join("msg_u1.json"), USER).unwrap();
        let mut cache = LegacyCache::default();
        cache.refresh(storage, 0);
        assert_eq!(cache.records().count(), 1);
        // Horizon after the files' mtime → nothing.
        cache.refresh(storage, i64::MAX);
        assert_eq!(cache.records().count(), 0);
        let session = read_legacy_session(storage, "ses_1").unwrap();
        assert_eq!(session.len(), 1);
        assert!(read_legacy_session(storage, "ses_missing").is_none());
    }
}
