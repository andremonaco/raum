//! Who wrote a prompt a session submitted.
//!
//! raum writes a record before it types or launches a prompt into a session
//! (another session's message, a command's output, doppel's launch prompt),
//! and a submission is matched against those records. A prompt no record
//! matches is the developer's only when they pressed Enter in that pane for
//! it and it is not shaped like one of raum's deliveries. Text markers only
//! ever lower trust: no text can make a prompt the developer's.
//!
//! Records are files, not memory: `raum session send` runs in its own
//! process, and an initial prompt may be submitted after the app restarted.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::session_ref::DELIVERY_TAG_PREFIX;

/// Who wrote a prompt a session submitted. Only `Typed` is the developer's
/// words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PromptAuthor {
    /// No raum delivery matched, the developer pressed Enter in that pane
    /// since its previous prompt, and the text does not look like a raum
    /// delivery.
    Typed,
    /// `raum session send`: another agent session's message.
    Agent,
    /// doppel's launch prompt: a fix it started, or a card launched from
    /// the chat.
    Doppel,
    /// Text raum composed for the developer: a command's output sent back,
    /// a `!` command, a commit or review brief.
    Raum,
    /// Not established: nothing matched and no Enter from the developer, a
    /// prompt that looks delivered but matched no record, and every prompt
    /// journalled before authors were recorded.
    #[default]
    Unknown,
}

impl PromptAuthor {
    /// The stored name: `typed`, `agent`, `doppel`, `raum` or `unknown`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Typed => "typed",
            Self::Agent => "agent",
            Self::Doppel => "doppel",
            Self::Raum => "raum",
            Self::Unknown => "unknown",
        }
    }
}

/// raum's delivery shapes: the trimmed text starts with `[raum-msg-` and
/// contains `[/raum-msg-` ([`DELIVERY_TAG_PREFIX`]), or its first or last
/// non-empty line, trimmed, is exactly `(doppel:<6 hex>)` (doppel's launch
/// prompts start with it; older ones ended with it). A card id quoted inside
/// a sentence is not a shape. Only ever lowers trust.
#[must_use]
pub fn looks_delivered(text: &str) -> bool {
    let text = text.trim();
    let wrapped = text.starts_with(&format!("[{DELIVERY_TAG_PREFIX}"))
        && text.contains(&format!("[/{DELIVERY_TAG_PREFIX}"));
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    wrapped
        || lines.next().is_some_and(is_claim_line)
        || lines.next_back().is_some_and(is_claim_line)
}

/// `(doppel:<6 hex>)`, the line doppel's launch prompts start with.
fn is_claim_line(line: &str) -> bool {
    line.strip_prefix("(doppel:")
        .and_then(|rest| rest.strip_suffix(')'))
        .is_some_and(|id| id.len() == 6 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The author when no delivery record matched: `Typed` only when the
/// developer pressed Enter for it and it does not look delivered, else
/// `Unknown`.
#[must_use]
pub fn unmatched_author(developer_enter: bool, text: &str) -> PromptAuthor {
    if developer_enter && !looks_delivered(text) {
        PromptAuthor::Typed
    } else {
        PromptAuthor::Unknown
    }
}

/// Hex sha256 of `text` with every run of whitespace made one space and the
/// ends trimmed, so a harness that reports a delivery with other line
/// endings or indentation still matches. Computed on the full text on both
/// sides (a submission's before it is cut for storage).
#[must_use]
pub fn prompt_digest(text: &str) -> String {
    let normalised = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let digest = Sha256::digest(normalised.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// How long a record waits for its submission. A harness may sit on a trust
/// dialog before it takes its first prompt.
pub const DELIVERY_TTL_MS: u64 = 24 * 60 * 60 * 1000;
/// How far a submission's clock may run behind the record's.
pub const DELIVERY_CLOCK_SLACK_MS: u64 = 5_000;

/// Attempts at a free file name before `expect` gives up.
const NAME_ATTEMPTS: u16 = 16;

/// One expected delivery, as stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    session_id: String,
    author: PromptAuthor,
    digest: String,
    at_ms: u64,
}

/// Expected deliveries, one file each:
/// `{config_root}/state/deliveries/<session_id>.<at_ms>-<4 hex>.json`
/// holding `{session_id, author, digest, at_ms}`.
#[derive(Debug, Clone)]
pub struct Deliveries {
    dir: PathBuf,
}

impl Deliveries {
    #[must_use]
    pub fn new(config_root: &Path) -> Self {
        Self {
            dir: config_root.join("state").join("deliveries"),
        }
    }

    /// Record that raum is about to deliver `text` into `session_id`, as
    /// `author`. Written before the text goes in. Refuses `Typed` and
    /// `Unknown`: a record can never make a prompt the developer's. Refuses
    /// a session id that is empty, contains `/` or starts with `.`.
    ///
    /// # Errors
    /// `InvalidInput` for the refusals above; any I/O error writing the file.
    pub fn expect(
        &self,
        session_id: &str,
        author: PromptAuthor,
        text: &str,
        now_ms: u64,
    ) -> io::Result<()> {
        if matches!(author, PromptAuthor::Typed | PromptAuthor::Unknown) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a delivery record cannot say the developer typed it",
            ));
        }
        if !valid_session_id(session_id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a session id",
            ));
        }
        self.ensure_dir()?;
        let record = Record {
            session_id: session_id.to_string(),
            author,
            digest: prompt_digest(text),
            at_ms: now_ms,
        };
        let body = serde_json::to_vec(&record).map_err(io::Error::other)?;
        let start = next_suffix();
        // The temp file starts with a dot, so `take` never reads it as a
        // record; a session id never does.
        let tmp = self.dir.join(format!(
            ".{session_id}.{now_ms}-{start:04x}.{}.tmp",
            std::process::id()
        ));
        let written = write_private(&tmp, &body);
        let linked = written.and_then(|()| {
            // A hard link never replaces a file, so two records written in
            // the same millisecond cannot clobber each other.
            let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
            for n in 0..NAME_ATTEMPTS {
                let suffix = start.wrapping_add(n);
                let name = self
                    .dir
                    .join(format!("{session_id}.{now_ms}-{suffix:04x}.json"));
                match fs::hard_link(&tmp, &name) {
                    Ok(()) => return Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = e,
                    Err(e) => return Err(e),
                }
            }
            Err(last)
        });
        let _ = fs::remove_file(&tmp);
        linked
    }

    /// The author of the oldest record for `session_id` with this digest
    /// that was written no later than `submitted_at_ms` (allowing
    /// [`DELIVERY_CLOCK_SLACK_MS`]) and has not expired. That record is
    /// removed: one delivery, one submission. Expired records seen on the
    /// way are removed too.
    #[must_use]
    pub fn take(
        &self,
        session_id: &str,
        digest: &str,
        submitted_at_ms: u64,
    ) -> Option<PromptAuthor> {
        if !valid_session_id(session_id) {
            return None;
        }
        let entries = fs::read_dir(&self.dir).ok()?;
        let mut candidates: Vec<(u64, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some((sid, at_ms)) = parse_name(name) else {
                continue;
            };
            if submitted_at_ms >= at_ms.saturating_add(DELIVERY_TTL_MS) {
                let _ = fs::remove_file(entry.path());
                continue;
            }
            if sid == session_id && at_ms <= submitted_at_ms.saturating_add(DELIVERY_CLOCK_SLACK_MS)
            {
                candidates.push((at_ms, entry.path()));
            }
        }
        candidates.sort();
        for (_, path) in candidates {
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let Ok(record) = serde_json::from_slice::<Record>(&bytes) else {
                continue;
            };
            if record.session_id != session_id
                || record.digest != digest
                || matches!(record.author, PromptAuthor::Typed | PromptAuthor::Unknown)
            {
                continue;
            }
            // Whoever removes it took it; a record another submission
            // took first is not ours.
            if fs::remove_file(&path).is_ok() {
                return Some(record.author);
            }
        }
        None
    }

    fn ensure_dir(&self) -> io::Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))
    }
}

fn valid_session_id(session_id: &str) -> bool {
    !session_id.is_empty() && !session_id.starts_with('.') && !session_id.contains(['/', '\0'])
}

/// `<session_id>.<at_ms>-<4 hex>.json` → `(session_id, at_ms)`.
fn parse_name(name: &str) -> Option<(&str, u64)> {
    if name.starts_with('.') {
        return None;
    }
    let stem = name.strip_suffix(".json")?;
    let (sid, stamp) = stem.rsplit_once('.')?;
    let (at_ms, suffix) = stamp.split_once('-')?;
    if suffix.len() != 4 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some((sid, at_ms.parse().ok()?))
}

/// A file only its owner can read, written whole.
fn write_private(path: &Path, body: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(body)?;
    file.sync_all()
}

/// A file name suffix that differs between processes and calls.
fn next_suffix() -> u16 {
    static COUNTER: AtomicU16 = AtomicU16::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    #[allow(clippy::cast_possible_truncation)]
    let mixed = (nanos as u16) ^ (std::process::id() as u16);
    mixed.wrapping_add(COUNTER.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doppel::model::DoppelItem;
    use crate::doppel::prompt::build_fix_prompt;
    use crate::session_ref::compose_message;

    const T: u64 = 1_700_000_000_000;

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn launch() -> String {
        build_fix_prompt(
            &DoppelItem {
                id: "ab12cd".into(),
                title: "Add a test for the parser".into(),
                ..DoppelItem::default()
            },
            &crate::doppel::Ledger::default(),
        )
    }

    #[test]
    fn a_typed_correction_quoting_a_card_id_stays_typed() {
        let text = "the fix for doppel:ab12cd broke the parser, keep the old one";
        assert!(!looks_delivered(text));
        assert_eq!(unmatched_author(true, text), PromptAuthor::Typed);
        // Quoting the marker line inside a sentence is not the shape either.
        assert_eq!(
            unmatched_author(true, "why did (doppel:ab12cd) start twice?"),
            PromptAuthor::Typed
        );
    }

    #[test]
    fn a_delivered_brief_with_the_same_id_is_doppel() {
        let dir = tempfile::tempdir().unwrap();
        let deliveries = Deliveries::new(dir.path());
        let text = launch();
        deliveries
            .expect("raum-codex-1", PromptAuthor::Doppel, &text, T)
            .unwrap();
        // The harness reports it with a trailing newline: still the same.
        let digest = prompt_digest(&format!("{text}\n"));
        assert_eq!(
            deliveries.take("raum-codex-1", &digest, T + 1_000),
            Some(PromptAuthor::Doppel)
        );
        // One delivery, one submission.
        assert_eq!(deliveries.take("raum-codex-1", &digest, T + 2_000), None);
        // Without its record it is not the developer's, Enter or not.
        assert_eq!(unmatched_author(true, &text), PromptAuthor::Unknown);
    }

    #[test]
    fn markers_only_lower_trust() {
        let delivered = compose_message(None, &format!("{DELIVERY_TAG_PREFIX}3fa91c"), "hi there");
        assert!(looks_delivered(&delivered));
        assert_eq!(unmatched_author(true, &delivered), PromptAuthor::Unknown);

        let claimed = "please look at the parser\n\n(doppel:ab12cd)\n  ";
        assert!(looks_delivered(claimed));
        assert_eq!(unmatched_author(true, claimed), PromptAuthor::Unknown);
        // Launch prompts now start with the marker line.
        let leading = "\n (doppel:ab12cd)\n\nplease look at the parser";
        assert!(looks_delivered(leading));
        assert_eq!(unmatched_author(true, leading), PromptAuthor::Unknown);
        assert!(looks_delivered("(doppel:ab12cd)"));

        assert_eq!(
            unmatched_author(false, "fix the flaky test"),
            PromptAuthor::Unknown
        );
        assert_eq!(
            unmatched_author(true, "fix the flaky test"),
            PromptAuthor::Typed
        );

        // Opened but never closed, or a tag quoted mid-text: not a shape.
        for text in [
            "[raum-msg-3fa91c something I typed",
            "why does [raum-msg-3fa91c show up next to [/raum-msg-3fa91c]?",
            "(doppel:ab12cz)",
            "(doppel:ab12cd) and more",
        ] {
            assert!(!looks_delivered(text), "{text}");
        }
    }

    #[test]
    fn a_record_never_makes_a_prompt_typed() {
        let dir = tempfile::tempdir().unwrap();
        let deliveries = Deliveries::new(dir.path());
        for author in [PromptAuthor::Typed, PromptAuthor::Unknown] {
            let err = deliveries
                .expect("raum-claude-1", author, "hello", T)
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
        for bad in ["", ".hidden", "a/b"] {
            let err = deliveries
                .expect(bad, PromptAuthor::Agent, "hello", T)
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
        assert!(files(&dir.path().join("state").join("deliveries")).is_empty());

        // A record file that says `typed` (written by hand) is ignored.
        deliveries
            .expect("raum-claude-1", PromptAuthor::Agent, "hello", T)
            .unwrap();
        let ddir = dir.path().join("state").join("deliveries");
        let name = files(&ddir).remove(0);
        let forged = serde_json::json!({
            "session_id": "raum-claude-1", "author": "typed",
            "digest": prompt_digest("hello"), "at_ms": T,
        });
        fs::write(ddir.join(&name), forged.to_string()).unwrap();
        assert_eq!(
            deliveries.take("raum-claude-1", &prompt_digest("hello"), T),
            None
        );
    }

    #[test]
    fn records_belong_to_one_session_and_expire() {
        let dir = tempfile::tempdir().unwrap();
        let deliveries = Deliveries::new(dir.path());
        let ddir = dir.path().join("state").join("deliveries");
        let text = "line one\r\nline two\n";
        deliveries
            .expect("raum-claude-1", PromptAuthor::Agent, text, T)
            .unwrap();

        let mode = fs::metadata(&ddir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let file = ddir.join(&files(&ddir)[0]);
        let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let digest = prompt_digest("  line one\nline two");
        assert_eq!(deliveries.take("raum-claude-2", &digest, T + 10), None);
        assert_eq!(deliveries.take("raum-claude-", &digest, T + 10), None);
        // Before it was written (beyond the clock slack): not yet.
        assert_eq!(
            deliveries.take("raum-claude-1", &digest, T - DELIVERY_CLOCK_SLACK_MS - 1),
            None
        );
        assert_eq!(files(&ddir).len(), 1);
        assert_eq!(
            deliveries.take("raum-claude-1", &digest, T + 10),
            Some(PromptAuthor::Agent)
        );
        assert!(files(&ddir).is_empty());

        // Past its time it matches nothing and is removed.
        deliveries
            .expect("raum-claude-1", PromptAuthor::Raum, text, T)
            .unwrap();
        deliveries
            .expect("raum-other-9", PromptAuthor::Raum, "other", T)
            .unwrap();
        assert_eq!(
            deliveries.take("raum-claude-1", &digest, T + DELIVERY_TTL_MS),
            None
        );
        assert!(files(&ddir).is_empty(), "{:?}", files(&ddir));

        // Two records with the same text are taken oldest first, one each.
        deliveries
            .expect("raum-claude-1", PromptAuthor::Raum, text, T + 5)
            .unwrap();
        deliveries
            .expect("raum-claude-1", PromptAuthor::Agent, text, T)
            .unwrap();
        deliveries
            .expect("raum-claude-1", PromptAuthor::Agent, text, T)
            .unwrap();
        assert_eq!(files(&ddir).len(), 3);
        let take = || deliveries.take("raum-claude-1", &digest, T + 10);
        assert_eq!(take(), Some(PromptAuthor::Agent));
        assert_eq!(take(), Some(PromptAuthor::Agent));
        assert_eq!(take(), Some(PromptAuthor::Raum));
        assert_eq!(take(), None);
    }

    #[test]
    fn the_digest_ignores_whitespace_only() {
        assert_eq!(prompt_digest("a  b\n\tc "), prompt_digest("a b c"));
        assert_ne!(prompt_digest("a b c"), prompt_digest("a b d"));
        assert_eq!(prompt_digest("x").len(), 64);
        assert_eq!(PromptAuthor::default(), PromptAuthor::Unknown);
        assert_eq!(
            serde_json::to_value(PromptAuthor::Raum).unwrap(),
            PromptAuthor::Raum.as_str()
        );
    }
}
