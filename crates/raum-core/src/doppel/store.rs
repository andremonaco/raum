//! On-disk layout: `state/doppel/<project-slug>/{ledger.json, journal.jsonl}`.
//!
//! Both files are machine-owned. The ledger is rewritten atomically; the
//! journal is append-only and compacted once it outgrows its window. A
//! corrupt ledger is quarantined (renamed aside) rather than overwritten, the
//! same contract the TOML stores follow.

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use tracing::warn;

use super::model::{JournalEntry, Ledger, ThreadMessage};
use crate::store::{StoreError, atomic_write};

/// Journal entries kept on disk. An observer run reads far fewer; the rest is
/// headroom for a long quiet stretch between runs.
pub const JOURNAL_KEEP: usize = 400;
/// Thread messages kept on disk.
pub const THREAD_KEEP: usize = 300;
/// Compact when the journal has grown this far past [`JOURNAL_KEEP`].
const JOURNAL_SLACK: usize = 200;

#[derive(Debug, Clone)]
pub struct DoppelStore {
    root: PathBuf,
}

impl DoppelStore {
    /// `root` is the doppel state dir (`paths::doppel_dir()` in production).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Per-project directory. Slugs are already filesystem-safe; anything
    /// that is not is flattened so a hostile slug cannot escape the root.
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

    fn ledger_path(&self, slug: &str) -> PathBuf {
        self.project_dir(slug).join("ledger.json")
    }

    fn journal_path(&self, slug: &str) -> PathBuf {
        self.project_dir(slug).join("journal.jsonl")
    }

    /// Missing file → empty ledger. Unparsable file → quarantined, empty
    /// ledger returned.
    pub fn load_ledger(&self, slug: &str) -> Ledger {
        let path = self.ledger_path(slug);
        let Ok(raw) = fs::read_to_string(&path) else {
            return Ledger::default();
        };
        match serde_json::from_str(&raw) {
            Ok(l) => l,
            Err(e) => {
                let aside = path.with_extension("json.corrupt");
                warn!(path = %path.display(), error = %e, "doppel ledger unparsable; quarantined");
                let _ = fs::rename(&path, aside);
                Ledger::default()
            }
        }
    }

    pub fn save_ledger(&self, slug: &str, ledger: &Ledger) -> Result<(), StoreError> {
        fs::create_dir_all(self.project_dir(slug))?;
        let bytes = serde_json::to_vec_pretty(ledger).map_err(std::io::Error::other)?;
        atomic_write(&self.ledger_path(slug), &bytes)
    }

    /// Append one entry, assigning its sequence number. Returns the entry as
    /// written.
    pub fn append_journal(
        &self,
        slug: &str,
        mut entry: JournalEntry,
    ) -> Result<JournalEntry, StoreError> {
        fs::create_dir_all(self.project_dir(slug))?;
        let existing = self.read_journal(slug);
        entry.seq = existing.last().map_or(1, |e| e.seq + 1);
        let path = self.journal_path(slug);
        if existing.len() >= JOURNAL_KEEP + JOURNAL_SLACK {
            let mut kept: Vec<&JournalEntry> = existing[existing.len() - JOURNAL_KEEP + 1..]
                .iter()
                .collect();
            kept.push(&entry);
            let mut bytes = Vec::new();
            for e in kept {
                write_line(&mut bytes, e)?;
            }
            atomic_write(&path, &bytes)?;
        } else {
            let mut bytes = Vec::new();
            write_line(&mut bytes, &entry)?;
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?
                .write_all(&bytes)?;
        }
        Ok(entry)
    }

    /// Whole journal, oldest first. Unparsable lines are skipped.
    pub fn read_journal(&self, slug: &str) -> Vec<JournalEntry> {
        read_journal_file(&self.journal_path(slug))
    }

    /// Entries with `seq > cursor`, oldest first.
    pub fn journal_since(&self, slug: &str, cursor: u64) -> Vec<JournalEntry> {
        let mut all = self.read_journal(slug);
        all.retain(|e| e.seq > cursor);
        all
    }

    fn thread_path(&self, slug: &str) -> PathBuf {
        self.project_dir(slug).join("thread.jsonl")
    }

    /// Append one message to the project's conversation, assigning its
    /// sequence number. Returns the message as written.
    pub fn append_thread(
        &self,
        slug: &str,
        mut message: ThreadMessage,
    ) -> Result<ThreadMessage, StoreError> {
        fs::create_dir_all(self.project_dir(slug))?;
        let path = self.thread_path(slug);
        let existing: Vec<ThreadMessage> = read_jsonl(&path);
        message.seq = existing.last().map_or(1, |m| m.seq + 1);
        let mut bytes = Vec::new();
        if existing.len() >= THREAD_KEEP + JOURNAL_SLACK {
            for m in &existing[existing.len() - THREAD_KEEP + 1..] {
                write_json_line(&mut bytes, m)?;
            }
            write_json_line(&mut bytes, &message)?;
            atomic_write(&path, &bytes)?;
        } else {
            write_json_line(&mut bytes, &message)?;
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?
                .write_all(&bytes)?;
        }
        Ok(message)
    }

    /// The newest `limit` messages, oldest first.
    pub fn read_thread(&self, slug: &str, limit: usize) -> Vec<ThreadMessage> {
        let mut all: Vec<ThreadMessage> = read_jsonl(&self.thread_path(slug));
        let skip = all.len().saturating_sub(limit);
        all.drain(..skip);
        all
    }

    /// Forget a project (ledger and journal). Used when a project is removed.
    pub fn forget(&self, slug: &str) {
        let _ = fs::remove_dir_all(self.project_dir(slug));
    }
}

fn write_line(out: &mut Vec<u8>, entry: &JournalEntry) -> Result<(), StoreError> {
    write_json_line(out, entry)
}

fn write_json_line<T: serde::Serialize>(out: &mut Vec<u8>, value: &T) -> Result<(), StoreError> {
    serde_json::to_writer(&mut *out, value).map_err(std::io::Error::other)?;
    out.push(b'\n');
    Ok(())
}

fn read_jsonl<T: serde::de::DeserializeOwned>(path: &Path) -> Vec<T> {
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str(l.trim()).ok())
        .collect()
}

fn read_journal_file(path: &Path) -> Vec<JournalEntry> {
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| serde_json::from_str(l.trim()).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doppel::model::{DoppelItem, JournalKind};

    fn entry(text: &str) -> JournalEntry {
        JournalEntry {
            kind: JournalKind::Prompt,
            session: "s".into(),
            text: text.into(),
            ..JournalEntry::default()
        }
    }

    #[test]
    fn ledger_round_trips_and_missing_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        assert_eq!(store.load_ledger("p"), Ledger::default());
        let ledger = Ledger {
            items: vec![DoppelItem {
                id: "abc123".into(),
                title: "t".into(),
                ..DoppelItem::default()
            }],
            paused: true,
            ..Ledger::default()
        };
        store.save_ledger("p", &ledger).unwrap();
        assert_eq!(store.load_ledger("p"), ledger);
    }

    #[test]
    fn corrupt_ledger_is_quarantined_not_clobbered() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        fs::create_dir_all(store.project_dir("p")).unwrap();
        fs::write(store.ledger_path("p"), "{not json").unwrap();
        assert_eq!(store.load_ledger("p"), Ledger::default());
        assert!(store.project_dir("p").join("ledger.json.corrupt").is_file());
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
    fn thread_appends_in_order_and_reads_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        for t in ["one", "two", "three"] {
            store
                .append_thread(
                    "p",
                    ThreadMessage {
                        text: t.into(),
                        ..ThreadMessage::default()
                    },
                )
                .unwrap();
        }
        let last_two = store.read_thread("p", 2);
        assert_eq!(
            last_two
                .iter()
                .map(|m| (m.seq, m.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(2, "two"), (3, "three")]
        );
        assert!(store.read_thread("other", 10).is_empty());
    }

    #[test]
    fn hostile_slug_stays_inside_root() {
        let store = DoppelStore::new("/tmp/doppel");
        assert_eq!(
            store.project_dir("../../etc"),
            PathBuf::from("/tmp/doppel/______etc")
        );
    }
}
