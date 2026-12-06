//! respond's sync and reads (plan 60 §3.1): after each beat, the issue
//! list the watch read, the viewer's login and permission (cached a day),
//! and for at most five issues their comments and state decide which
//! issues doppel follows and where each stands
//! (`raum_core::doppel::duty::respond`). Code only, free. Before a step,
//! [`material`] reads the issue's text and picks the code it points at;
//! the developer's clicks are [`act`].

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use raum_core::doppel::duty::respond::{
    self, ACTION_COPY_REPLY, ACTION_FIX, ACTION_INVESTIGATE, ACTION_SCHEDULE, Excerpt,
    IssueMaterial, IssueView, RespondDetail,
};
use raum_core::doppel::duty::work::Material;
use raum_core::doppel::duty::{Opened, Tell};
use raum_core::doppel::headless::SCRUBBED_ENV;
use raum_core::doppel::{
    DoppelOp, DoppelOps, Duty, DutyFilter, DutyKind, LedgerLimits, ThreadRole, WATCH_ISSUES,
    is_secret_path,
};
use serde_json::Value;
use tauri::{AppHandle, Runtime};
use tracing::{debug, warn};

use super::super::dispatch::{FixOrigin, dispatch_fix};
use super::super::service::{DoppelService, Research, now_ms};
use super::super::watch::{WatchReport, gh_json};
use crate::commands::github::gh;

/// Largest file an excerpt is read from.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// How long one `git grep` for an identifier may take.
const GREP_TIMEOUT: Duration = Duration::from_secs(5);
/// What doppel says once when the viewer may not close issues. Not a
/// blind watch: the issue list was read, only following it is left out.
pub(super) const NO_PERMISSION: &str =
    "You cannot close issues in this repository, so doppel follows none of them.";

/// The viewer's login and whether they may close issues, read again once
/// a day.
async fn viewer(svc: &DoppelService, slug: &str, root: &Path, now: u64) -> Option<(String, bool)> {
    let work = svc.ledger(slug).work;
    if let Some(can) = work.viewer_can_close
        && !work.viewer_login.is_empty()
        && now.saturating_sub(work.viewer_checked_ms) < respond::VIEWER_KEPT_MS
    {
        return Some((work.viewer_login, can));
    }
    let permission = gh_json(gh::run(root, &["repo", "view", "--json", "viewerPermission"]).await)
        .ok()?
        .get("viewerPermission")
        .and_then(Value::as_str)
        .map(str::to_string)?;
    let login = gh_json(gh::run(root, &["api", "user"]).await)
        .ok()?
        .get("login")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|l| !l.is_empty())?;
    let can = respond::may_close(&permission);
    svc.mutate(slug, |ledger, now| {
        ledger.work.viewer_login.clone_from(&login);
        ledger.work.viewer_can_close = Some(can);
        ledger.work.viewer_checked_ms = now;
        true
    });
    Some((login, can))
}

async fn view(root: &Path, number: u64, fields: &str) -> Result<IssueView, String> {
    let n = number.to_string();
    let json = gh_json(gh::run(root, &["issue", "view", &n, "--json", fields]).await)?;
    respond::parse_view(&json).ok_or_else(|| format!("gh showed no issue #{number}"))
}

/// The merged pull request of a card a respond duty led to, if any.
fn merged_fix(svc: &DoppelService, slug: &str, duty: &Duty) -> Option<u64> {
    let ledger = svc.ledger(slug);
    ledger
        .items
        .iter()
        .filter(|i| {
            duty.item_id.as_deref() == Some(i.id.as_str()) || i.sources.contains(&duty.subject)
        })
        .filter_map(|i| i.pr.as_ref())
        .find(|pr| pr.state == "merged")
        .map(|pr| pr.number)
}

/// Bring the project's respond duties up to this beat. `muted`: the issues
/// watch is switched off, so nothing of it is followed any more.
pub(super) async fn sync(
    svc: &DoppelService,
    slug: &str,
    root: &Path,
    muted: bool,
    report: &WatchReport,
    now: u64,
) -> Vec<Tell> {
    let store = svc.store();
    let live: Vec<Duty> = store
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Respond)
        .collect();
    let mut tells: Vec<Tell> = Vec::new();
    if muted {
        for duty in &live {
            if let Ok(Some(after)) = store.update_duty(slug, &duty.id, now, |d| {
                respond::drop_muted(d);
                true
            }) {
                tells.push(respond::tell(&after));
            }
        }
        return tells;
    }
    // The list could not be read: nothing is known about any issue.
    if !report.collected.iter().any(|w| w == WATCH_ISSUES) {
        return tells;
    }
    let Some((login, can_close)) = viewer(svc, slug, root, now).await else {
        debug!(
            project = slug,
            "doppel: who you are on GitHub is unknown; no issue followed"
        );
        return tells;
    };
    let mut work = svc.ledger(slug).work;
    if work.respond_unable_told == can_close {
        svc.mutate(slug, |ledger, _| {
            ledger.work.respond_unable_told = !can_close;
            true
        });
        if !can_close {
            svc.post(slug, ThreadRole::Event, NO_PERMISSION, None);
        }
    }
    if !can_close {
        return tells;
    }
    let rows = &report.issues;
    if work.respond_since_ms == 0 {
        // Following begins now: what is open already is the backlog.
        work.respond_since_ms = now;
        let backlog = respond::backlog(rows, now, &login);
        svc.mutate(slug, |ledger, _| {
            ledger.work.respond_since_ms = now;
            true
        });
        if backlog > 0 {
            svc.post(
                slug,
                ThreadRole::Event,
                &respond::backlog_line(backlog),
                None,
            );
        }
        return tells;
    }
    let mut seen: BTreeMap<u64, u64> = work
        .respond_seen
        .iter()
        .filter(|(n, _)| rows.iter().any(|r| r.number == **n))
        .map(|(n, at)| (*n, *at))
        .collect();
    let mut room = respond::room(&live);
    for number in respond::to_view(rows, &live, &seen, work.respond_since_ms, &login) {
        let followed = live.iter().find(|d| respond::number_of(d) == Some(number));
        // No room for another: not read, and not marked as read, so it is
        // read once there is room.
        if followed.is_none() && room == 0 {
            continue;
        }
        let view = match view(root, number, respond::VIEW_FIELDS).await {
            Ok(view) => view,
            Err(e) => {
                debug!(project = slug, issue = number, error = %e, "doppel: issue not read");
                continue;
            }
        };
        if let Some(duty) = followed {
            let fixed = merged_fix(svc, slug, duty);
            let mut told = false;
            let written = store.update_duty(slug, &duty.id, now, |d| {
                told = respond::advance(d, &view, &login, fixed, now);
                true
            });
            match written {
                Ok(Some(after)) if told => tells.push(respond::tell(&after)),
                Ok(_) => {}
                Err(e) => warn!(error = %e, project = slug, "doppel: issue duty not saved"),
            }
            continue;
        }
        seen.insert(number, view.updated_ms);
        let Some(new) = respond::opens(&view, &login, work.respond_since_ms, now) else {
            continue;
        };
        match store.open_duty(slug, new, now) {
            Ok(Opened::New(duty)) => {
                room -= 1;
                seen.remove(&number);
                tells.push(respond::tell(&duty));
            }
            Ok(_) => {}
            Err(e) => warn!(error = %e, project = slug, "doppel: issue duty not opened"),
        }
    }
    if seen != work.respond_seen {
        work.respond_seen = seen;
        svc.mutate(slug, |ledger, _| {
            ledger.work.respond_seen = std::mem::take(&mut work.respond_seen);
            true
        });
    }
    tells
}

// ---- before a step -------------------------------------------------------

/// What a respond step is shown: the issue with its text, and the code it
/// points at, picked by code (`path:line` tokens that exist in the
/// project, identifiers in backticks found with `git grep`).
pub(super) async fn material(root: &Path, duty: &Duty) -> Result<Material, String> {
    let number = respond::number_of(duty).ok_or("this is not an issue")?;
    let view = view(root, number, respond::TEXT_FIELDS).await?;
    let mut text = view.body.clone();
    for c in &view.comments {
        text.push('\n');
        text.push_str(&c.body);
    }
    let (at, names) = respond::places(&text);
    let mut excerpts: Vec<Excerpt> = Vec::new();
    for (path, line) in at {
        if let Some(e) = read_file(root, &path).and_then(|t| respond::excerpt(&path, &t, line)) {
            excerpts.push(e);
        }
    }
    for name in names {
        for (path, line) in grep(root, &name).await {
            if let Some(e) = read_file(root, &path).and_then(|t| respond::excerpt(&path, &t, line))
            {
                excerpts.push(e);
            }
        }
    }
    Ok(Material::Issue(Box::new(IssueMaterial {
        view,
        excerpts: respond::cap_excerpts(excerpts),
    })))
}

/// A file of the project as text: inside the root, not a credential file,
/// not too big.
pub(super) fn read_file(root: &Path, rel: &str) -> Option<String> {
    let rel_path = Path::new(rel);
    if is_secret_path(rel_path)
        || !rel_path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    let path = root.join(rel_path);
    let real = path.canonicalize().ok()?;
    // A link may lead out of the project, or to a credential file in it.
    let inside = real.strip_prefix(root.canonicalize().ok()?).ok()?;
    if is_secret_path(inside) {
        return None;
    }
    let meta = std::fs::metadata(&real).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    std::fs::read(&real)
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Where an identifier is in the tracked files: the first line in each of
/// at most [`respond::FILES_PER_IDENTIFIER`] files.
async fn grep(root: &Path, name: &str) -> Vec<(String, usize)> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args([
        "grep",
        "-n",
        "-I",
        "-F",
        "-w",
        "-m",
        "1",
        "--no-color",
        "-e",
        name,
        "--",
    ])
    .current_dir(root)
    .stdin(std::process::Stdio::null())
    .kill_on_drop(true);
    for key in SCRUBBED_ENV {
        cmd.env_remove(key);
    }
    let run = cmd.output();
    let Ok(Ok(out)) = tokio::time::timeout(GREP_TIMEOUT, run).await else {
        return Vec::new();
    };
    let mut found: Vec<(String, usize)> = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut parts = line.splitn(3, ':');
        let (Some(path), Some(n)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Ok(n) = n.parse::<usize>() else {
            continue;
        };
        if is_secret_path(Path::new(path)) || found.iter().any(|(p, _)| p == path) {
            continue;
        }
        found.push((path.to_string(), n));
        if found.len() >= respond::FILES_PER_IDENTIFIER {
            break;
        }
    }
    found
}

// ---- the developer's clicks ----------------------------------------------

/// A click on one of a respond duty's own ⋯ entries. Returns the sentence
/// the hint line shows (for `copy_reply`, the draft to copy).
pub(super) async fn act<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    slug: &str,
    duty: &Duty,
    action: &str,
) -> Result<String, String> {
    let now = now_ms();
    match action {
        ACTION_SCHEDULE => {
            svc.store()
                .update_duty(slug, &duty.id, now, |d| {
                    respond::schedule(d, None, now);
                    true
                })
                .map_err(|e| e.to_string())?;
            Ok("Scheduled. doppel brings it up again in a week.".to_string())
        }
        ACTION_COPY_REPLY => RespondDetail::of(duty)
            .decision
            .and_then(|d| d.draft)
            .ok_or_else(|| "There is no draft reply.".to_string()),
        ACTION_FIX => {
            let item = card(svc, slug, duty)?;
            dispatch_fix(app, slug, &item, FixOrigin::User).await?;
            Ok("Started a fix in a worktree.".to_string())
        }
        ACTION_INVESTIGATE => {
            let item = card(svc, slug, duty)?;
            let (svc, handle, slug) = (svc.clone(), app.clone(), slug.to_string());
            tauri::async_runtime::spawn(async move {
                if let Err(skip) = svc
                    .research(&handle, &slug, Research::Item(item), true)
                    .await
                {
                    debug!(?skip, "doppel: investigation of an issue did not start");
                }
            });
            Ok("Asked a stronger agent to look into this.".to_string())
        }
        _ => Err(duty.settle_refusal().to_string()),
    }
}

/// The card a fix or an investigation of the issue works on: the one it
/// already led to, else a new one marked as outside input, so doppel never
/// starts a fix of it on its own. The duty remembers it.
pub(super) fn card(svc: &DoppelService, slug: &str, duty: &Duty) -> Result<String, String> {
    let ledger = svc.ledger(slug);
    let existing = ledger
        .items
        .iter()
        .find(|i| {
            i.status.is_live()
                && (duty.item_id.as_deref() == Some(i.id.as_str())
                    || i.sources.contains(&duty.subject))
        })
        .map(|i| i.id.clone());
    let id = match existing {
        Some(id) => id,
        None => {
            let (title, why, mut evidence) = respond::card(duty);
            let url = RespondDetail::of(duty).url;
            if evidence.is_empty() {
                // Where to look: the issue itself.
                evidence.push(if url.is_empty() {
                    duty.subject.clone()
                } else {
                    url
                });
            }
            let op = DoppelOp {
                op: "add".to_string(),
                title: Some(title),
                why: Some(why),
                kind: Some("next".to_string()),
                evidence: Some(evidence),
                prompt: Some(respond::fix_prompt(duty)),
                watch: Some(WATCH_ISSUES.to_string()),
                sources: Some(vec![duty.subject.clone()]),
                ..DoppelOp::default()
            };
            let mut added = None;
            svc.mutate(slug, |ledger, now| {
                let limits = LedgerLimits {
                    // The developer asked for it: doppel's own cap on open
                    // cards does not stop a click.
                    max_open: usize::MAX,
                    outside_input: true,
                    ..LedgerLimits::default()
                };
                let ops = DoppelOps {
                    ops: vec![op],
                    ..DoppelOps::default()
                };
                let report = ledger.apply_ops(&ops, limits, now);
                added = report.added_ids.first().cloned();
                added.is_some()
            });
            added.ok_or_else(|| "doppel could not make a card for this.".to_string())?
        }
    };
    let _ = svc.store().update_duty(slug, &duty.id, now_ms(), |d| {
        let changed = d.item_id.as_deref() != Some(id.as_str());
        d.item_id = Some(id.clone());
        changed
    });
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts_are_read_only_from_project_files_that_hold_no_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("p");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/grid.rs"), "fn resize_split() {}\n").unwrap();
        std::fs::write(root.join(".env"), "TOKEN=1\n").unwrap();
        std::fs::write(dir.path().join("outside.rs"), "secret\n").unwrap();
        std::os::unix::fs::symlink(root.join(".env"), root.join("src/env.rs")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("outside.rs"), root.join("src/out.rs")).unwrap();
        assert_eq!(
            read_file(&root, "src/grid.rs").as_deref(),
            Some("fn resize_split() {}\n")
        );
        for path in [
            ".env",
            "src/env.rs",
            "src/out.rs",
            "../outside.rs",
            "/etc/hosts",
        ] {
            assert_eq!(read_file(&root, path), None, "{path}");
        }
    }
}
