//! The read-only checks doppel wants, asked as one question (plan 25
//! §3.10). The data lives here; the commands are built by code from parts
//! verified in the files, never by a model.

use serde::{Deserialize, Serialize};

/// What an item of the question runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    /// A status check of a part.
    #[default]
    Status,
    /// Find a scope value once, then the status check with it.
    LookupThenStatus,
    /// Read errors from a log target (plan 60's P6.10).
    Errors,
}

/// One item of the check question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckItem {
    /// Probe id, lookup id or log target id.
    pub key: String,
    pub kind: CheckKind,
    /// The entry id of the part it is built from.
    pub part: String,
    /// Code-made, in the owner's words.
    pub label: String,
    /// The exact command.
    pub command: String,
    /// What leaves the computer, for an `Errors` item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub left_out: bool,
}

/// The one question for a set of checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckQuestion {
    pub id: String,
    pub items: Vec<CheckItem>,
    pub asked_ms: u64,
    /// Asked under the first overview.
    pub first: bool,
}

/// A scope value the files do not give, looked up once by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Lookup {
    pub id: String,
    /// The entry id of the part.
    pub part: String,
    /// The scope key it finds (`resource_group`).
    pub key: String,
    pub command: String,
    /// The status check built with the value, `<resource group>` standing
    /// in for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub then: Option<String>,
    pub allowed_ms: u64,
    pub done_ms: u64,
    /// The question it was asked in.
    pub question: String,
}
