//! What doppel can see of each stage right now (plan 25 §3.9): computed
//! from the watches, the inventory and the checks, never stored.

use super::LifeStage;

/// Whether doppel can see something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SightStatus {
    /// It is read now.
    Allowed,
    /// Asked, not answered yet.
    Waiting,
    /// It cannot be read, and why.
    NotPossible { why: String },
    /// Nobody knows how it could be.
    Unknown,
}

/// One thing doppel looks at for a stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sight {
    /// The owner's words ("new issues").
    pub what: String,
    pub status: SightStatus,
    /// The entry id of the part it is about.
    pub part: Option<String>,
}

impl Sight {
    /// "label (why)" for what doppel cannot see; `None` for what it can or
    /// is waiting to.
    pub fn not_seen_label(&self) -> Option<String> {
        match &self.status {
            SightStatus::NotPossible { why } => Some(format!("{} ({why})", self.what)),
            SightStatus::Unknown => Some(self.what.clone()),
            SightStatus::Allowed | SightStatus::Waiting => None,
        }
    }
}

/// One stage: what is true right now and how doppel sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageSight {
    pub stage: LifeStage,
    /// At most three, failures first.
    pub now: Vec<String>,
    pub sights: Vec<Sight>,
}
