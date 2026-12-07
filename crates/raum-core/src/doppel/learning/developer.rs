//! Lines for the developer's own instruction files (plan 70 §3.1 point 6,
//! package L9, D3).
//!
//! A line merged into the instruction files of two projects is true of the
//! developer, not of one project. Code, never a model, proposes it for the
//! developer's own instruction file of each agent they use (`~/.claude/
//! CLAUDE.md` …), one question at a time across projects; only their Allow
//! writes it, inside a block marked as raum's
//! ([`crate::doppel::instructions::insert_in_raum_block`]), and the
//! receipt's Undo takes it out of exactly the files it went into.

use std::collections::BTreeMap;

use super::super::instructions;
use super::super::model::{
    Convention, ConventionState, DeveloperLine, Ledger, LessonScope, Refusal,
};
use super::{CONVENTION_GAP_MS, trim_conventions};

/// In how many projects a line must be merged before it is proposed for
/// the developer's own files.
pub const DEVELOPER_MIN_PROJECTS: usize = 2;

/// A line merged in enough projects, and the project whose ledger asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeveloperCandidate {
    /// The project that merged it last: the question is asked there.
    pub host: String,
    /// The line as that project merged it.
    pub line: String,
    /// The names of the projects that merged it, oldest merge first.
    pub projects: Vec<String>,
    /// Their slugs, in the same order.
    pub slugs: Vec<String>,
}

/// The line to propose next for the developer's own files, from every
/// project's ledger (`slug`, name, ledger): a project line `Merged` in at
/// least [`DEVELOPER_MIN_PROJECTS`] projects, compared as
/// [`instructions::normalized`], that no project ever had as a developer
/// line (whatever came of it), while no developer line waits for an answer
/// anywhere. The newest merge first.
#[must_use]
pub fn developer_candidate(projects: &[(&str, &str, &Ledger)]) -> Option<DeveloperCandidate> {
    let developer_lines = || {
        projects
            .iter()
            .flat_map(|(_, _, l)| &l.conventions)
            .filter(|c| c.developer.is_some())
    };
    if developer_lines().any(|c| {
        matches!(
            c.state,
            ConventionState::Proposed | ConventionState::Accepted
        )
    }) {
        return None;
    }
    // Per line: (merged at, slug, name, line) of every project's merge.
    let mut merged: BTreeMap<String, Vec<(u64, &str, &str, &str)>> = BTreeMap::new();
    for (slug, name, ledger) in projects {
        for c in &ledger.conventions {
            if c.developer.is_some() || c.state != ConventionState::Merged {
                continue;
            }
            let key = instructions::normalized(&c.line);
            if key.is_empty() {
                continue;
            }
            let merges = merged.entry(key).or_default();
            if !merges.iter().any(|(_, s, _, _)| s == slug) {
                merges.push((c.merged_at_ms, slug, name, c.line.as_str()));
            }
        }
    }
    merged
        .into_iter()
        .filter(|(key, merges)| {
            merges.len() >= DEVELOPER_MIN_PROJECTS
                && !developer_lines().any(|c| instructions::normalized(&c.line) == *key)
        })
        .map(|(_, mut merges)| {
            merges.sort_by_key(|(at, slug, _, _)| (*at, *slug));
            let (newest, host, _, line) = *merges.last().expect("at least two merges");
            let candidate = DeveloperCandidate {
                host: host.to_string(),
                line: line.to_string(),
                projects: merges.iter().map(|(_, _, n, _)| (*n).to_string()).collect(),
                slugs: merges.iter().map(|(_, s, _, _)| (*s).to_string()).collect(),
            };
            (newest, candidate)
        })
        .max_by(|(a, x), (b, y)| a.cmp(b).then_with(|| y.host.cmp(&x.host)))
        .map(|(_, candidate)| candidate)
}

/// Ask about `candidate` in its host's `ledger`: a `Proposed` convention
/// for `files` (absolute; `target` is how the question names them). The
/// host's own rule holds: one question about a line at a time, at most one
/// a week. `NotHere` without a file to write it to.
pub fn propose_for_developer(
    ledger: &mut Ledger,
    candidate: &DeveloperCandidate,
    files: Vec<String>,
    target: String,
    now_ms: u64,
) -> Result<String, Refusal> {
    if files.is_empty() {
        return Err(Refusal::NotHere);
    }
    let open = ledger.conventions.iter().any(|c| {
        matches!(
            c.state,
            ConventionState::Proposed | ConventionState::Accepted
        ) || now_ms.saturating_sub(c.created_at_ms) < CONVENTION_GAP_MS
    });
    if open {
        return Err(Refusal::Full);
    }
    let convention = Convention {
        id: ledger.fresh_id(&candidate.line, now_ms),
        line: candidate.line.clone(),
        scope: LessonScope::Developer,
        target,
        state: ConventionState::Proposed,
        created_at_ms: now_ms,
        developer: Some(DeveloperLine {
            projects: candidate.projects.clone(),
            files,
            written: Vec::new(),
        }),
        ..Convention::default()
    };
    let id = convention.id.clone();
    ledger.conventions.push(convention);
    trim_conventions(ledger);
    Ok(id)
}

/// The question under a line proposed for the developer's own files, exact.
#[must_use]
pub fn developer_question(c: &Convention) -> String {
    let projects = c
        .developer
        .as_ref()
        .map(|d| names(&d.projects))
        .unwrap_or_default();
    let line = c.line.trim();
    let line = line.strip_suffix('.').unwrap_or(line);
    format!(
        "Write this down for all your projects? You added \"{line}\" to the instruction files of \
         {projects}. I'd add it to {}, in a part marked as raum's, so your agents read it in every \
         project. Undo in the message that confirms it takes it out again.",
        c.target
    )
}

/// "a", "a and b", "a, b and c".
#[must_use]
pub fn names(list: &[String]) -> String {
    match list {
        [] => String::new(),
        [one] => one.clone(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

/// Allow wrote the accepted developer line `id` into `written`: it is in
/// those files from now (`Merged`), or `Failed` when it went into none.
/// `false` when there is no such accepted line.
pub fn developer_written(ledger: &mut Ledger, id: &str, written: Vec<String>, now_ms: u64) -> bool {
    let Some(c) = ledger
        .conventions
        .iter_mut()
        .find(|c| c.id == id && c.state == ConventionState::Accepted)
    else {
        return false;
    };
    let Some(developer) = c.developer.as_mut() else {
        return false;
    };
    c.state = if written.is_empty() {
        ConventionState::Failed
    } else {
        c.merged_at_ms = now_ms;
        ConventionState::Merged
    };
    developer.written = written;
    true
}

/// The developer's Undo on developer line `id`: taken out again, and never
/// proposed again (`Declined`). `false` when it is not in their files.
pub fn developer_undone(ledger: &mut Ledger, id: &str, now_ms: u64) -> bool {
    let Some(c) = undoable_mut(ledger, id) else {
        return false;
    };
    c.state = ConventionState::Declined;
    c.answered_at_ms = now_ms;
    true
}

/// The developer lines that Undo can still take out: written and not
/// taken out yet.
#[must_use]
pub fn undoable(ledger: &Ledger) -> Vec<&Convention> {
    ledger
        .conventions
        .iter()
        .filter(|c| {
            c.state == ConventionState::Merged
                && c.developer.as_ref().is_some_and(|d| !d.written.is_empty())
        })
        .collect()
}

fn undoable_mut<'a>(ledger: &'a mut Ledger, id: &str) -> Option<&'a mut Convention> {
    ledger.conventions.iter_mut().find(|c| {
        c.id == id
            && c.state == ConventionState::Merged
            && c.developer.as_ref().is_some_and(|d| !d.written.is_empty())
    })
}

#[cfg(test)]
mod tests;
