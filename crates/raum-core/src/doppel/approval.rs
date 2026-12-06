//! Project text the owner approved (plan 70 §3.2, package A6).
//!
//! A committed `DOPPEL.md` and the instructions in a committed `.raum.toml`
//! steer doppel, and whoever can change a branch can change them. So they
//! count as outside text until the developer approved that exact content:
//! only then do they reach the look, a chat answer or a run that starts
//! work; until then only the tool-less run that reads outside text sees
//! them. Who committed a change never matters, and nothing here asks git.
//!
//! Code, never a model, raises the question (one per path and content) and
//! only the developer's click answers it (`doppel_text_approve`).

use sha2::{Digest, Sha256};

use crate::doppel::model::{ApprovedText, Ledger, TextQuestion};
use crate::doppel::redact_text;

/// The path the instructions of a committed `.raum.toml` are kept under.
pub const REPO_INSTRUCTIONS_PATH: &str = ".raum.toml";
/// What "Show the file" expands, at most.
pub const PREVIEW_CHARS: usize = 6000;
/// The answer to a question about content that is no longer there.
pub const CHANGED_AGAIN: &str = "It changed again; doppel will ask about the new version.";

/// One project text that steers doppel, as read now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectText {
    /// Relative to the project root.
    pub path: String,
    /// The text, redacted: what a prompt may show.
    pub text: String,
    /// [`blob_of`] the content as read, before redaction: a changed secret
    /// is a change too.
    pub blob: String,
}

impl ProjectText {
    /// A `DOPPEL.md` read at `path`. `None` when it is not text or blank.
    #[must_use]
    pub fn playbook(path: &str, raw: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(raw).ok()?;
        if text.trim().is_empty() {
            return None;
        }
        Some(Self {
            path: path.to_string(),
            text: redact_text(text),
            blob: blob_of(raw),
        })
    }

    /// The instructions a committed `.raum.toml` gives doppel, as the config
    /// overlay read them (`DoppelConfig::repo_instructions`). Only they are
    /// what doppel would follow, so a change elsewhere in the file asks
    /// nothing. `None` without any.
    #[must_use]
    pub fn repo_instructions(instructions: &[String]) -> Option<Self> {
        let lines: Vec<&str> = instructions
            .iter()
            .map(|i| i.trim())
            .filter(|i| !i.is_empty())
            .collect();
        if lines.is_empty() {
            return None;
        }
        let raw = lines
            .iter()
            .map(|l| format!("- {l}"))
            .collect::<Vec<_>>()
            .join("\n");
        Some(Self {
            path: REPO_INSTRUCTIONS_PATH.to_string(),
            text: redact_text(&raw),
            blob: blob_of(raw.as_bytes()),
        })
    }

    /// The instructions again, one per line, for a prompt that lists them.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.text
            .lines()
            .map(|l| l.trim_start_matches("- ").to_string())
            .filter(|l| !l.trim().is_empty())
            .collect()
    }
}

/// The identity of one content: sha256 of its bytes, hex.
#[must_use]
pub fn blob_of(raw: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(raw).iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The developer approved exactly this content of this path.
#[must_use]
pub fn is_approved(ledger: &Ledger, text: &ProjectText) -> bool {
    ledger
        .approved_texts
        .iter()
        .any(|a| a.path == text.path && a.blob == text.blob)
}

/// `texts` split into what the developer approved (project text) and the
/// rest (outside text: only the outside run sees it).
#[must_use]
pub fn split<'a>(
    ledger: &Ledger,
    texts: &'a [ProjectText],
) -> (Vec<&'a ProjectText>, Vec<&'a ProjectText>) {
    texts.iter().partition(|t| is_approved(ledger, t))
}

/// Bring the open questions in line with `texts` as read now: one for each
/// path whose content nobody approved and the developer did not turn down,
/// kept while that content stays (so it is asked once), replaced when it
/// changes, gone when the content is approved, declined or gone. Whether
/// anything changed.
pub fn sync_questions(ledger: &mut Ledger, texts: &[ProjectText], now: u64) -> bool {
    let wanted: Vec<TextQuestion> = texts
        .iter()
        .filter(|t| !is_approved(ledger, t))
        .filter(|t| {
            !ledger
                .declined_texts
                .iter()
                .any(|d| d.path == t.path && d.blob == t.blob)
        })
        .map(|t| {
            ledger
                .text_questions
                .iter()
                .find(|q| q.path == t.path && q.blob == t.blob)
                .cloned()
                .unwrap_or_else(|| TextQuestion {
                    path: t.path.clone(),
                    blob: t.blob.clone(),
                    preview: t.text.chars().take(PREVIEW_CHARS).collect(),
                    asked_ms: now,
                    changed: ledger.approved_texts.iter().any(|a| a.path == t.path),
                })
        })
        .collect();
    if wanted == ledger.text_questions {
        return false;
    }
    ledger.text_questions = wanted;
    true
}

/// The question's words. `project` is the project's name.
#[must_use]
pub fn question_text(q: &TextQuestion, project: &str) -> String {
    let until = "Until you say yes, nothing it says starts work on its own.";
    if q.path == REPO_INSTRUCTIONS_PATH {
        let until = "Until you say yes, nothing they say starts work on its own.";
        return if q.changed {
            format!(
                "The instructions for doppel in .raum.toml of {project} have changed since you \
                 last said doppel may follow them. Should doppel follow them as they are now? {until}"
            )
        } else {
            format!(
                "The .raum.toml of {project} gives doppel instructions. Should doppel follow them \
                 as they are now? {until}"
            )
        };
    }
    let path = &q.path;
    if q.changed {
        format!(
            "{path} in {project} has changed since you last said doppel may follow it. Should \
             doppel follow it as it is now? {until}"
        )
    } else {
        format!(
            "{path} in {project} gives doppel instructions you have not approved yet. Should \
             doppel follow it as it is now? {until}"
        )
    }
}

/// The developer's answer to the question about `path` at `blob`, against
/// the content as read now (`current`). Allow makes that content project
/// text (replacing what was approved for the path); Not this one is
/// remembered only so the same content is not asked about again. Either
/// way the question closes. `Err` when the content changed since: nothing
/// is stored, and the next sync asks about the new content.
pub fn answer(
    ledger: &mut Ledger,
    current: &[ProjectText],
    path: &str,
    blob: &str,
    allow: bool,
    now: u64,
) -> Result<String, &'static str> {
    if !current.iter().any(|t| t.path == path && t.blob == blob) {
        return Err(CHANGED_AGAIN);
    }
    let entry = ApprovedText {
        path: path.to_string(),
        blob: blob.to_string(),
        at_ms: now,
    };
    let label = if path == REPO_INSTRUCTIONS_PATH {
        "the instructions in .raum.toml"
    } else {
        path
    };
    ledger.text_questions.retain(|q| q.path != path);
    if allow {
        ledger.approved_texts.retain(|a| a.path != path);
        ledger.declined_texts.retain(|d| d.path != path);
        ledger.approved_texts.push(entry);
        Ok(format!(
            "doppel follows {label} as it is now, and asks again when it changes."
        ))
    } else {
        ledger.declined_texts.retain(|d| d.path != path);
        ledger.declined_texts.push(entry);
        Ok(format!(
            "doppel does not follow {label} as it is now, and asks again when it changes."
        ))
    }
}

#[cfg(test)]
mod tests;
