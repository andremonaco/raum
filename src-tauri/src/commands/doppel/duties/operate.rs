//! operate's reads, sync, step material and clicks (plan 60 §3.5,
//! `raum_core::doppel::duty::operate`). After each beat, every log target
//! the developer allowed is read at most every 15 minutes: each read is an
//! argv built by code (`LogProvider::fetches`), checked again right before
//! it runs (`check_fetch`), run with raum's session variables removed, in
//! its own process group, with a read cap and a timeout, and reduced to
//! counts and signatures at once (`logs::reduce`). The raw text is dropped
//! there: it is never stored, logged, journalled or put into a prompt. The
//! reads cost no model run, so they happen at any pace; only the explain
//! step is gated.
//!
//! An Azure target (plan 60 §3.9) is read every 30 minutes up to 10 minutes
//! ago, with two fixed queries (`AzureShape`) reduced by
//! `logs::reduce_rows`; a Log Analytics target first looks its workspace id
//! up once (again a day later when that found nothing). After
//! `FAILING_AFTER` failed reads in a row a target says why
//! (`LogTarget.failing`), in words code makes from the exit and the error
//! output; one good read clears it.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use raum_core::config::DoppelConfig;
use raum_core::doppel::duty::operate::{
    self, ACTION_FIX, ACTION_INVESTIGATE, ACTION_SAMPLES, JudgeInput, LogMaterial, LogVerdict,
    OperateDetail,
};
use raum_core::doppel::duty::work::Material;
use raum_core::doppel::duty::{Opened, Tell};
use raum_core::doppel::knowledge::{
    DEFAULT_TAIL, FAILING_AFTER, LogProvider, LogTarget, WORKSPACE_NOT_FOUND, check_lookup,
    failure_reason, workspace_id_of, workspace_lookup,
};
use raum_core::doppel::logs::{self, LogDigest, LogFormat};
use raum_core::doppel::store::LOG_WINDOW_KEEP_MS;
use raum_core::doppel::understanding::not_watched_lines;
use raum_core::doppel::{
    DoppelOp, DoppelOps, Duty, DutyFilter, DutyKind, JournalEntry, JournalKind, LedgerLimits,
    WATCH_LOGS,
};
use raum_core::usage::time::parse_rfc3339_ms;
use serde_json::Value;
use tauri::{AppHandle, Runtime};
use tracing::{debug, warn};

use super::super::dispatch::{FixOrigin, dispatch_fix};
use super::super::service::{DoppelService, Research, now_ms};
use super::super::watch::{self, gh_json, run_bounded_raw};
use super::maintain::{class_known, in_repo};
use crate::commands::github::gh;

const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Bytes read from one read's output.
const READ_CAP: usize = 4 * 1024 * 1024;
const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;

/// Targets being read now (`root\tslug\ttarget`).
static READING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// When a read of a target last failed: the next try waits as long as a
/// read would.
static FAILED: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());

/// Why reads stopped for a project, said on the duties they end.
pub(super) const MUTED: &str = "You switched error counts from logs off.";
pub(super) const OBSERVE_OFF: &str = "doppel no longer checks what runs in this project.";
const REMOVED: &str = "That log target was removed.";

/// Where a read's text and the deploy marker come from: the CLIs, or a
/// recording in tests.
pub(super) trait LogReader: Sync {
    /// Run one read: its exit code, its output (at most [`READ_CAP`]
    /// bytes) and whether the cap cut it.
    fn read(
        &self,
        root: &Path,
        argv: &[String],
    ) -> impl Future<Output = Result<(Option<i32>, String, bool), String>> + Send;
    /// When the newest deployment to `environment` was made; with none
    /// named, the repository's newest when all its recent deployments went
    /// to one environment. `None` when unknown.
    fn last_deploy(
        &self,
        root: &Path,
        environment: Option<&str>,
    ) -> impl Future<Output = Option<u64>> + Send;
}

/// The real reader: the log CLIs and `gh`.
pub(super) struct Cli;

impl LogReader for Cli {
    fn read(
        &self,
        root: &Path,
        argv: &[String],
    ) -> impl Future<Output = Result<(Option<i32>, String, bool), String>> + Send {
        let (root, argv) = (root.to_path_buf(), argv.to_vec());
        async move { run_bounded_raw(&root, &argv, READ_TIMEOUT, READ_CAP).await }
    }

    fn last_deploy(
        &self,
        root: &Path,
        environment: Option<&str>,
    ) -> impl Future<Output = Option<u64>> + Send {
        let (root, environment) = (root.to_path_buf(), environment.map(str::to_string));
        async move {
            let list = gh_json(
                gh::run(
                    &root,
                    &["api", "repos/{owner}/{repo}/deployments?per_page=15"],
                )
                .await,
            )
            .ok()?;
            newest_deploy(&list, environment.as_deref())
        }
    }
}

/// The newest deployment's time in `list` (GitHub's, newest first) to
/// `environment`, or with none named, when every one went to the same
/// environment.
pub(super) fn newest_deploy(list: &Value, environment: Option<&str>) -> Option<u64> {
    let rows = list.as_array()?;
    let env_of = |d: &Value| {
        d.get("environment")
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let wanted = match environment {
        Some(env) => env.to_string(),
        None => {
            let envs: BTreeSet<String> = rows.iter().filter_map(env_of).collect();
            if envs.len() != 1 {
                return None;
            }
            envs.into_iter().next()?
        }
    };
    rows.iter()
        .filter(|d| env_of(d).as_deref() == Some(wanted.as_str()))
        .filter_map(|d| d.get("created_at").and_then(Value::as_str))
        .filter_map(parse_rfc3339_ms)
        .filter_map(|ms| u64::try_from(ms).ok())
        .max()
}

/// Holds a target as being read; released when dropped.
struct Reading(String);

impl Reading {
    fn take(key: &str) -> Option<Self> {
        let mut set = READING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if set.insert(key.to_string()) {
            Some(Self(key.to_string()))
        } else {
            None
        }
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        READING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// The key of one target of one project in [`READING`] and [`FAILED`].
fn key_of(root: &Path, slug: &str, target: &str) -> String {
    format!("{}\t{slug}\t{target}", root.display())
}

fn failed_recently(key: &str, every: u64, now: u64) -> bool {
    FAILED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(key)
        .is_some_and(|at| now.saturating_sub(*at) < every)
}

fn note_failure(key: &str, now: Option<u64>) {
    let mut map = FAILED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match now {
        Some(at) => map.insert(key.to_string(), at),
        None => map.remove(key),
    };
}

/// The `--tail` a read asked for.
fn tail_of(argv: &[String]) -> Option<u32> {
    argv.iter()
        .find_map(|a| a.strip_prefix("--tail="))
        .and_then(|n| n.parse().ok())
}

/// Read `target`'s window `since..until` and reduce it. An error says why
/// in words for the developer; no output is in it.
async fn read_target<L: LogReader>(
    reader: &L,
    root: &Path,
    target: &LogTarget,
    since: u64,
    until: u64,
) -> Result<LogDigest, String> {
    let fetches = target
        .provider
        .fetches(&target.scope, &target.limits, since, until)?;
    let azure = target.provider.is_azure();
    let mut digests = Vec::new();
    for fetch in fetches {
        if let Err(why) = target.provider.check_fetch(&target.scope, &fetch.argv) {
            warn!(%why, "doppel: a log read code did not build was refused");
            return Err(why);
        }
        let program = fetch.argv.first().cloned().unwrap_or_default();
        let (exit, text, cut) = match reader.read(root, &fetch.argv).await {
            Ok(read) => read,
            Err(why) if azure => return Err(failure_reason(&fetch.argv, None, &why)),
            Err(why) => return Err(why),
        };
        if azure && (exit != Some(0) || cut) {
            return Err(if cut {
                "its answer was too long".to_string()
            } else {
                failure_reason(&fetch.argv, exit, &text)
            });
        }
        if exit != Some(0) && !cut {
            return Err(match exit {
                Some(code) => format!("`{program}` ended with exit code {code}"),
                None => format!("`{program}` did not finish in time"),
            });
        }
        let (root, format) = (root.to_path_buf(), fetch.format);
        if azure {
            let digest = tokio::task::spawn_blocking(move || {
                logs::reduce_rows(
                    format,
                    &text,
                    since,
                    until,
                    |class| class_known(&root, class),
                    |path, line| in_repo(&root, path, line),
                )
            })
            .await
            .map_err(|e| e.to_string())??;
            digests.push(digest);
            continue;
        }
        let tail = tail_of(&fetch.argv).map(|t| t.min(DEFAULT_TAIL));
        let mut digest = tokio::task::spawn_blocking(move || {
            logs::reduce(
                format,
                &text,
                since,
                until,
                |class| class_known(&root, class),
                |path, line| in_repo(&root, path, line),
            )
        })
        .await
        .map_err(|e| e.to_string())?;
        digest.apply_caps(tail, cut);
        // Fly keeps only a short buffer: with no line from before the
        // window, older lines may be missing.
        if format == LogFormat::Fly && digest.earlier == 0 {
            digest.truncated = true;
        }
        digests.push(digest);
    }
    Ok(operate::combine(digests))
}

/// Bring operate's duties in `slug` up to this beat: read each allowed
/// target that is due, store what the read counted, and open, close or
/// leave the duties by [`operate::judge`]. `stopped`: why reads stopped
/// for the project (the logs muted, observing off); its duties end then.
/// Code only, at any pace; returns what the developer must be told.
pub(super) async fn sync<L: LogReader>(
    svc: &DoppelService,
    slug: &str,
    root: &Path,
    stopped: Option<&str>,
    reader: &L,
    now: u64,
) -> Vec<Tell> {
    let store = svc.store();
    let live: Vec<Duty> = store
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Operate)
        .collect();
    let mut tells = Vec::new();
    let ledger = svc.ledger(slug);
    let targets: Vec<LogTarget> = ledger.knowledge.allowed_targets().cloned().collect();
    for duty in &live {
        let why = stopped.or_else(|| {
            let target = OperateDetail::of(duty).target;
            (!targets.iter().any(|t| t.id == target)).then_some(REMOVED)
        });
        if let Some(why) = why {
            let after = store.update_duty(slug, &duty.id, now, |d| {
                operate::drop_with(d, why);
                true
            });
            match after {
                Ok(Some(after)) => tells.push(tell(&after, why, false)),
                Ok(None) => {}
                Err(e) => warn!(error = %e, project = slug, "doppel: error duty not saved"),
            }
        }
    }
    if stopped.is_some() {
        return tells;
    }
    let offset_min = watch::local_utc_offset() / 60;
    for mut target in targets {
        let Some((since, until)) = operate::next_window(&target, now) else {
            continue;
        };
        let key = key_of(root, slug, &target.id);
        if failed_recently(&key, operate::read_every(&target), now) {
            continue;
        }
        let Some(_reading) = Reading::take(&key) else {
            continue;
        };
        if !find_workspace(svc, slug, root, &mut target, reader, now).await {
            continue;
        }
        let digest = match read_target(reader, root, &target, since, until).await {
            Ok(digest) => digest,
            Err(why) => {
                debug!(project = slug, target = %target.id, %why, "doppel: log read failed");
                note_failure(&key, Some(now));
                read_went_wrong(svc, slug, &target.id, &why);
                for duty in live_of(svc, slug, &target.id) {
                    let _ = store
                        .update_duty(slug, &duty.id, now, |d| operate::read_failed(d, &why, now));
                }
                continue;
            }
        };
        note_failure(&key, None);
        let deploy = reader
            .last_deploy(root, target.environment.as_deref())
            .await;
        tells.extend(take_read(
            svc, slug, target, &digest, until, deploy, now, offset_min,
        ));
    }
    tells
}

/// A Log Analytics target without its workspace id looks it up first, once
/// (again a day after a lookup that found nothing): the lookup is built by
/// code and checked like a fetch, and its output is kept only when it is
/// exactly one GUID. It runs through the raw runner, since the probe
/// redaction would blank the id; no model ever sees it. Returns whether the
/// target can be read now.
async fn find_workspace<L: LogReader>(
    svc: &DoppelService,
    slug: &str,
    root: &Path,
    target: &mut LogTarget,
    reader: &L,
    now: u64,
) -> bool {
    if target.provider != LogProvider::LogAnalytics || target.scope.contains_key("workspace_id") {
        return true;
    }
    if target.lookup_tried_ms > 0 && now.saturating_sub(target.lookup_tried_ms) < DAY_MS {
        return false;
    }
    let Some(argv) = workspace_lookup(&target.scope) else {
        return false;
    };
    let found = match check_lookup(&target.scope, &argv) {
        Ok(()) => match reader.read(root, &argv).await {
            Ok((Some(0), text, false)) => workspace_id_of(&text),
            _ => None,
        },
        Err(why) => {
            warn!(%why, project = slug, "doppel: a lookup code did not build was refused");
            None
        }
    };
    let id = target.id.clone();
    svc.mutate(slug, |ledger, _| {
        let Some(t) = ledger.knowledge.log_targets.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        match &found {
            Some(workspace) => {
                t.scope
                    .insert("workspace_id".to_string(), workspace.clone());
                t.lookup_tried_ms = 0;
                if t.failing.as_deref() == Some(WORKSPACE_NOT_FOUND) {
                    t.failing = None;
                }
            }
            None => {
                t.lookup_tried_ms = now;
                t.failing = Some(WORKSPACE_NOT_FOUND.to_string());
            }
        }
        true
    });
    match found {
        Some(workspace) => {
            target.scope.insert("workspace_id".to_string(), workspace);
            true
        }
        None => false,
    }
}

/// A read of `target` failed: counted, and after [`FAILING_AFTER`] in a
/// row the target says why.
fn read_went_wrong(svc: &DoppelService, slug: &str, target: &str, why: &str) {
    svc.mutate(slug, |ledger, _| {
        let Some(t) = ledger
            .knowledge
            .log_targets
            .iter_mut()
            .find(|t| t.id == target)
        else {
            return false;
        };
        t.failures = t.failures.saturating_add(1);
        if t.failures >= FAILING_AFTER {
            t.failing = Some(why.to_string());
        }
        true
    });
}

/// The live operate duties of `target`.
fn live_of(svc: &DoppelService, slug: &str, target: &str) -> Vec<Duty> {
    svc.store()
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Operate && OperateDetail::of(d).target == target)
        .collect()
}

fn tell(duty: &Duty, text: &str, urgent: bool) -> Tell {
    Tell {
        duty_id: duty.id.clone(),
        item_id: duty.item_id.clone(),
        text: text.to_string(),
        urgent,
    }
}

/// Store one read of `target` and act on what [`operate::judge`] makes of
/// it.
#[allow(clippy::too_many_arguments)]
fn take_read(
    svc: &DoppelService,
    slug: &str,
    mut target: LogTarget,
    digest: &LogDigest,
    until: u64,
    deploy: Option<u64>,
    now: u64,
    offset_min: i32,
) -> Vec<Tell> {
    let store = svc.store();
    let window = operate::window_of(digest);
    if let Err(e) = store.append_log_window(slug, &target.id, &window) {
        warn!(error = %e, project = slug, "doppel: log read not stored");
        return Vec::new();
    }
    let mut catalog = store.log_signatures(slug, &target.id);
    let changed = operate::merge_catalog(&mut catalog, digest, now);
    if let Err(e) = store.upsert_log_signatures(slug, &target.id, &changed) {
        warn!(error = %e, project = slug, "doppel: log signatures not stored");
    }
    target.covered_until_ms = until;
    if let Some(at) = deploy {
        target.last_deploy_ms = at;
    }
    svc.mutate(slug, |ledger, _| {
        let Some(t) = ledger
            .knowledge
            .log_targets
            .iter_mut()
            .find(|t| t.id == target.id)
        else {
            return false;
        };
        t.covered_until_ms = target.covered_until_ms;
        t.last_deploy_ms = target.last_deploy_ms;
        t.failures = 0;
        t.failing = None;
        true
    });
    let windows = store.log_windows(slug, &target.id, now.saturating_sub(LOG_WINDOW_KEEP_MS));
    let open = live_of(svc, slug, &target.id);
    let verdicts = operate::judge(&JudgeInput {
        target: &target,
        windows: &windows,
        catalog: &catalog,
        open: &open,
        now_ms: now,
        offset_min,
    });
    let mut tells = Vec::new();
    for verdict in verdicts {
        match &verdict {
            LogVerdict::Open {
                subject,
                sig,
                line,
                fact,
                ..
            } => {
                let explained = sig
                    .as_deref()
                    .and_then(|id| catalog.iter().find(|s| s.id == id))
                    .and_then(|s| s.explained.as_ref());
                let Some(new) = operate::opens(&target, &verdict, explained, now) else {
                    continue;
                };
                match store.open_duty(slug, new, now) {
                    Ok(Opened::New(duty)) => {
                        tells.push(tell(&duty, line, target.notify));
                        journal(svc, slug, JournalKind::Fact, subject, fact, now);
                    }
                    Ok(_) => {}
                    Err(e) => warn!(error = %e, project = slug, "doppel: error duty not opened"),
                }
            }
            LogVerdict::Close { subject, line } => {
                for duty in open.iter().filter(|d| &d.subject == subject) {
                    let after = store.update_duty(slug, &duty.id, now, |d| {
                        operate::close(d, line, now);
                        true
                    });
                    if let Ok(Some(after)) = after {
                        tells.push(tell(&after, line, false));
                        journal(svc, slug, JournalKind::FactCleared, subject, line, now);
                    }
                }
            }
            LogVerdict::Unsure { subject } => {
                for duty in open.iter().filter(|d| &d.subject == subject) {
                    let _ = store.update_duty(slug, &duty.id, now, operate::unsure);
                }
            }
        }
    }
    tells
}

/// A code-made fact for the next look, from the `logs` source: counts,
/// classes and places only.
fn journal(svc: &DoppelService, slug: &str, kind: JournalKind, key: &str, text: &str, now: u64) {
    svc.append_journal(
        slug,
        JournalEntry {
            at_ms: now,
            kind,
            session: WATCH_LOGS.to_string(),
            key: Some(key.to_string()),
            text: text.to_string(),
            ..JournalEntry::default()
        },
    );
}

// ---- the explain step --------------------------------------------------------

/// What the explain step of `duty` is shown: its signature as counted,
/// with the redacted samples. The rate has no step.
pub(super) fn material(
    svc: &DoppelService,
    slug: &str,
    duty: &Duty,
    cfg: &DoppelConfig,
) -> Result<Material, String> {
    let d = OperateDetail::of(duty);
    let sig = d.sig.ok_or("the rate has nothing to explain")?;
    let ledger = svc.ledger(slug);
    let target = ledger
        .knowledge
        .allowed_targets()
        .find(|t| t.id == d.target)
        .ok_or("the log target is gone")?;
    let store = svc.store();
    let state = store
        .log_signatures(slug, &d.target)
        .into_iter()
        .find(|s| s.id == sig)
        .ok_or("doppel no longer has that error")?;
    let since = duty.created_at_ms.saturating_sub(HOUR_MS);
    let count = store
        .log_windows(slug, &d.target, since)
        .iter()
        .flat_map(|w| w.sigs.iter())
        .filter(|(id, _)| *id == sig)
        .map(|(_, n)| *n)
        .sum();
    Ok(Material::Logs(Box::new(LogMaterial {
        label: target.label.clone(),
        count,
        first_ms: state.first_seen_ms,
        last_ms: state.last_seen_ms,
        class: state.class,
        status: state.status,
        location: state.location,
        samples: state.samples,
        offset_min: watch::local_utc_offset() / 60,
        azure: target.provider.is_azure(),
        part: target
            .part
            .as_deref()
            .and_then(|part| ledger.understanding.part_line(part)),
        not_watched: not_watched_lines(&super::super::understanding::sights_of(
            svc,
            slug,
            cfg,
            &ledger,
            now_ms(),
        )),
    })))
}

/// After the explain step: what it said is kept on the signature, so a
/// recurrence within a day is not explained again and bad requests from
/// outside are counted apart from the rate.
pub(super) fn after_answer(svc: &DoppelService, slug: &str, duty: &Duty) {
    let d = OperateDetail::of(duty);
    let (Some(sig), Some(explained)) = (d.sig, d.explained) else {
        return;
    };
    let store = svc.store();
    let Some(mut state) = store
        .log_signatures(slug, &d.target)
        .into_iter()
        .find(|s| s.id == sig)
    else {
        return;
    };
    state.explained = Some(explained);
    if let Err(e) = store.upsert_log_signatures(slug, &d.target, &[state]) {
        warn!(error = %e, project = slug, "doppel: explanation not kept");
    }
}

/// The redacted examples of signature `sig` of `target`, for ⋯ Show
/// examples: shown to the developer in a popover, never posted to the
/// thread. Empty when the target is not allowed or the error is gone.
pub(in super::super) fn samples(
    svc: &DoppelService,
    slug: &str,
    target: &str,
    sig: &str,
) -> Vec<String> {
    let allowed = svc
        .ledger(slug)
        .knowledge
        .allowed_targets()
        .any(|t| t.id == target);
    if !allowed {
        return Vec::new();
    }
    svc.store()
        .log_signatures(slug, target)
        .into_iter()
        .find(|s| s.id == sig)
        .map(|s| s.samples)
        .unwrap_or_default()
}

// ---- clicks ------------------------------------------------------------------

/// The developer picked one of an error's ⋯ entries. Investigate and Fix
/// work on a card marked outside input: the explanation came from log
/// lines, so neither ever starts on its own.
pub(super) async fn act<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    slug: &str,
    duty: &Duty,
    action: &str,
) -> Result<String, String> {
    match action {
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
                    debug!(?skip, "doppel: investigation of an error did not start");
                }
            });
            Ok("Asked a stronger agent to look into this.".to_string())
        }
        ACTION_SAMPLES => Err("The examples open from the message's menu.".to_string()),
        _ => Err(duty.settle_refusal().to_string()),
    }
}

/// The card a fix or an investigation of the error works on: the one it
/// already led to, else a new one marked as outside input.
fn card(svc: &DoppelService, slug: &str, duty: &Duty) -> Result<String, String> {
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
    let id = if let Some(id) = existing {
        id
    } else {
        let d = OperateDetail::of(duty);
        let label = ledger
            .knowledge
            .log_targets
            .iter()
            .find(|t| t.id == d.target)
            .map_or_else(|| "the service".to_string(), |t| t.label.clone());
        let (title, why, mut evidence, prompt) = operate::card(duty, &label);
        if evidence.is_empty() {
            evidence.push(duty.subject.clone());
        }
        let op = DoppelOp {
            op: "add".to_string(),
            title: Some(title),
            why: Some(why),
            kind: Some("next".to_string()),
            evidence: Some(evidence),
            prompt: Some(prompt),
            watch: Some(WATCH_LOGS.to_string()),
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
    };
    let _ = svc.store().update_duty(slug, &duty.id, now_ms(), |d| {
        let changed = d.item_id.as_deref() != Some(id.as_str());
        d.item_id = Some(id.clone());
        changed
    });
    Ok(id)
}
