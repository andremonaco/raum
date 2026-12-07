//! Lines in the developer's own instruction files (plan 70 L9, D3).
//!
//! A line merged into the instruction files of two projects is proposed,
//! by code, for the developer's own file of each agent they use in those
//! projects (`HeadlessHarness::user_instruction_file`). Only their Allow
//! writes it, and only inside raum's block
//! (`instructions::insert_in_raum_block`): a file that is a link, is not
//! text, or whose block cannot be told apart is left alone. The receipt
//! names every file; its Undo takes the line out of exactly those files, and
//! only where it is still as raum wrote it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use raum_core::config::TrackedSession;
use raum_core::doppel::harness::HeadlessHarness;
use raum_core::doppel::instructions::{
    MalformedBlock, insert_in_raum_block, remove_from_raum_block, user_files,
};
use raum_core::doppel::learning::developer::{
    self, DeveloperCandidate, developer_candidate, names, propose_for_developer,
};
use raum_core::doppel::{ConventionState, Ledger, ThreadMessage, ThreadRole};
use tracing::{info, warn};

use super::service::{DoppelService, now_ms};

/// The most of a developer's own file read.
const MAX_USER_FILE_BYTES: u64 = 512 * 1024;
/// An accepted line older than this was cut off before it was written (a
/// crash): it failed, so the next one can be asked.
const STALE_ACCEPTED_MS: u64 = 60 * 60 * 1000;

/// One project as a source of developer lines: its slug, its name, and the
/// agents the developer uses there.
pub(super) struct Source {
    pub slug: String,
    pub name: String,
    pub in_use: Vec<&'static dyn HeadlessHarness>,
}

/// The developer's home folder.
pub(super) fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

/// `path` as the chat names it: `~/…` under `home`.
pub(super) fn shown(path: &Path, home: &Path) -> String {
    path.strip_prefix(home).map_or_else(
        |_| path.display().to_string(),
        |rest| format!("~/{}", rest.display()),
    )
}

/// The text of a developer's own file, empty when it does not exist yet
/// (in a folder that does). `Err` with why it is left alone.
fn read_user_file(path: &Path) -> Result<String, &'static str> {
    use std::io::Read;
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err("it is a link"),
        Ok(m) if !m.file_type().is_file() => Err("it is not a file"),
        Ok(m) if m.len() > MAX_USER_FILE_BYTES => Err("it is too large"),
        Ok(_) => {
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .and_then(|f| f.take(MAX_USER_FILE_BYTES).read_to_end(&mut bytes))
                .map_err(|_| "it cannot be read")?;
            String::from_utf8(bytes).map_err(|_| "it is not plain text")
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if path.parent().is_some_and(Path::is_dir) {
                Ok(String::new())
            } else {
                Err("its folder does not exist")
            }
        }
        Err(_) => Err("it cannot be read"),
    }
}

/// `text` into `path` in one step: a file beside it, renamed over it, with
/// the old file's permissions.
fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.raum-{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Whether `line` could go into `path` now: readable as text, a block
/// that can be told apart, and not said there already.
fn writable(path: &Path, line: &str) -> bool {
    read_user_file(path)
        .ok()
        .is_some_and(|text| matches!(insert_in_raum_block(&text, line), Ok(Some(_))))
}

/// Propose the next line for the developer's own files, if one is due
/// (code only): fails a line accepted long ago and never written, then
/// asks about the line merged in two of `sources` in the project that
/// merged it last. The files are those of every agent the developer uses
/// in those projects that do not say it yet. The line's id when asked.
pub(super) fn propose(
    svc: &DoppelService,
    sources: &[Source],
    home: &Path,
    now: u64,
) -> Option<String> {
    for source in sources {
        svc.mutate(&source.slug, fail_stale);
    }
    let ledgers: Vec<Ledger> = sources.iter().map(|s| svc.ledger(&s.slug)).collect();
    let all: Vec<(&str, &str, &Ledger)> = sources
        .iter()
        .zip(&ledgers)
        .map(|(s, l)| (s.slug.as_str(), s.name.as_str(), l))
        .collect();
    let candidate = developer_candidate(&all)?;
    let mut in_use: Vec<&'static dyn HeadlessHarness> = Vec::new();
    for source in sources.iter().filter(|s| candidate.slugs.contains(&s.slug)) {
        for h in &source.in_use {
            if !in_use.iter().any(|x| x.kind() == h.kind()) {
                in_use.push(*h);
            }
        }
    }
    let files: Vec<PathBuf> = user_files(home, &in_use)
        .into_iter()
        .filter(|f| writable(f, &candidate.line))
        .collect();
    asked(svc, &candidate, &files, home, now)
}

fn asked(
    svc: &DoppelService,
    candidate: &DeveloperCandidate,
    files: &[PathBuf],
    home: &Path,
    now: u64,
) -> Option<String> {
    let target = names(&files.iter().map(|f| shown(f, home)).collect::<Vec<_>>());
    let files: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
    let mut id = None;
    svc.mutate(&candidate.host, |ledger, _| {
        id = propose_for_developer(ledger, candidate, files, target, now).ok();
        id.is_some()
    });
    if let Some(id) = &id {
        info!(project = %candidate.host, convention = %id, "doppel: a line proposed for the developer's own files");
    }
    id
}

/// An accepted developer line not written within [`STALE_ACCEPTED_MS`]
/// failed.
fn fail_stale(ledger: &mut Ledger, now: u64) -> bool {
    let stale: Vec<String> = ledger
        .conventions
        .iter()
        .filter(|c| {
            c.developer.is_some()
                && c.state == ConventionState::Accepted
                && now.saturating_sub(c.answered_at_ms) > STALE_ACCEPTED_MS
        })
        .map(|c| c.id.clone())
        .collect();
    let mut changed = false;
    for id in stale {
        changed |= developer::developer_written(ledger, &id, Vec::new(), now);
    }
    changed
}

/// After the developer's Allow on developer line `id` in `slug`: write it
/// into each of its files that can take it, record which, and post the
/// receipt (its ⋯ menu has Undo). Returns the receipt's text.
pub(super) fn write(svc: &DoppelService, slug: &str, id: &str, home: &Path) -> String {
    let ledger = svc.ledger(slug);
    let Some(c) = ledger
        .conventions
        .iter()
        .find(|c| c.id == id && c.state == ConventionState::Accepted)
    else {
        return "That line is no longer waiting to be written.".to_string();
    };
    let Some(developer) = c.developer.as_ref() else {
        return "That line is for the project's own file.".to_string();
    };
    let mut written: Vec<String> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    for file in &developer.files {
        let path = Path::new(file);
        let why = match read_user_file(path) {
            Err(why) => why,
            Ok(text) => match insert_in_raum_block(&text, &c.line) {
                Err(MalformedBlock) => "its raum part is not as raum wrote it",
                Ok(None) => "it says this already",
                Ok(Some(new)) => match write_whole(path, &new) {
                    Ok(()) => {
                        written.push(file.clone());
                        continue;
                    }
                    Err(e) => {
                        warn!(project = slug, file, error = %e, "doppel: a developer line not written");
                        "it could not be written"
                    }
                },
            },
        };
        left.push(format!("{} ({why})", shown(path, home)));
    }
    let line = c.line.trim().trim_end_matches('.').to_string();
    let now = now_ms();
    svc.mutate(slug, |ledger, now| {
        developer::developer_written(ledger, id, written.clone(), now)
    });
    let mut text = if written.is_empty() {
        format!("I could not add \"{line}\" to any of your files.")
    } else {
        let files: Vec<String> = written.iter().map(|f| shown(Path::new(f), home)).collect();
        format!(
            "Added \"{line}\" to {}. Undo in this message's ⋯ menu takes it out again.",
            names(&files)
        )
    };
    if !left.is_empty() {
        let _ = write!(text, " Left alone: {}.", names(&left));
    }
    svc.post_message(
        slug,
        ThreadMessage {
            at_ms: now,
            role: ThreadRole::Doppel,
            text: text.clone(),
            convention_ids: if written.is_empty() {
                Vec::new()
            } else {
                vec![id.to_string()]
            },
            ..ThreadMessage::default()
        },
    );
    text
}

/// The developer's Undo on developer line `id` (the receipt's ⋯ menu):
/// out of every file it was written into where it is still as written,
/// never asked about again. Returns the sentence the chat shows.
pub(super) fn undo(
    svc: &DoppelService,
    slug: &str,
    id: &str,
    home: &Path,
) -> Result<String, String> {
    let ledger = svc.ledger(slug);
    let c = developer::undoable(&ledger)
        .into_iter()
        .find(|c| c.id == id)
        .cloned()
        .ok_or_else(|| "That line is no longer in your files.".to_string())?;
    let written = c
        .developer
        .as_ref()
        .map(|d| d.written.clone())
        .unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    for file in &written {
        let path = Path::new(file);
        let removed = read_user_file(path)
            .ok()
            .and_then(|text| remove_from_raum_block(&text, &c.line));
        let done = match removed {
            Some(text) if text.is_empty() => std::fs::remove_file(path).is_ok(),
            Some(text) => write_whole(path, &text).is_ok(),
            None => false,
        };
        if done {
            out.push(shown(path, home));
        } else {
            left.push(shown(path, home));
        }
    }
    svc.mutate(slug, |ledger, now| {
        developer::developer_undone(ledger, id, now)
    });
    super::learning::clicked(svc, slug, &format!("C{id}"), &c.line, "undo");
    let line = c.line.trim().trim_end_matches('.');
    let mut said = if out.is_empty() {
        format!("\"{line}\" was not in your files as I wrote it; I left them as they are.")
    } else {
        format!("Took \"{line}\" out of {}.", names(&out))
    };
    if !out.is_empty() && !left.is_empty() {
        let _ = write!(said, " {} changed since; left as it is.", names(&left));
    }
    said.push_str(" I won't ask about this line again.");
    Ok(said)
}

/// On a project's scheduled beat: propose the next line for the
/// developer's own files when one is due, across every project doppel is
/// on for. Blocking (reads files).
pub(super) fn on_beat<R: tauri::Runtime>(svc: &DoppelService, app: &tauri::AppHandle<R>, now: u64) {
    use tauri::Manager as _;
    let Some(home) = home() else {
        return;
    };
    let state: tauri::State<'_, crate::state::AppHandleState> = app.state();
    let slugs: Vec<String> = DoppelService::active_projects_in(&state)
        .into_iter()
        .map(|(slug, _, _)| slug)
        .collect();
    let (projects, sessions) = {
        let Ok(store) = state.config_store.lock() else {
            return;
        };
        let projects: Vec<(String, String, Option<raum_core::agent::AgentKind>)> = slugs
            .into_iter()
            .filter_map(|slug| {
                let p = store.read_project(&slug).ok().flatten()?;
                Some((slug, p.name, p.agent_defaults.default))
            })
            .collect();
        let sessions = store
            .read_sessions()
            .map(|s| s.sessions)
            .unwrap_or_default();
        (projects, sessions)
    };
    if projects.len() < developer::DEVELOPER_MIN_PROJECTS {
        return;
    }
    let sources = sources(svc, &projects, &sessions, now);
    if propose(svc, &sources, &home, now).is_some() {
        for (slug, _, _) in &projects {
            super::notify(app, slug);
        }
    }
}

/// The projects doppel is on for, as sources of developer lines.
pub(super) fn sources(
    svc: &DoppelService,
    projects: &[(String, String, Option<raum_core::agent::AgentKind>)],
    sessions: &[TrackedSession],
    now: u64,
) -> Vec<Source> {
    projects
        .iter()
        .map(|(slug, name, default)| Source {
            slug: slug.clone(),
            name: name.clone(),
            in_use: super::learning::harnesses_in_use(svc.store(), slug, sessions, *default, now),
        })
        .collect()
}

#[cfg(test)]
mod tests;
