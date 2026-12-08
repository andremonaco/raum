//! Worktree setup script: the orchestration half.
//!
//! Hydration clones everything git ignores into a new worktree. For what it
//! has to leave out (a Python virtual environment), raum has an agent write a
//! `postCreate` script — see [`raum_core::worktree_setup`] for what the agent
//! is told and how its answer is read. This module decides when that happens,
//! runs the agent, and keeps the result:
//!
//! 1. **Run.** Started by itself the first time a project turns out to need
//!    it and no `postCreate` script is configured: when the project is added,
//!    when it is opened (covers projects added earlier), or — as a last net —
//!    when a worktree is created, from the app or by an agent running
//!    `raum worktree create` in a pane; or by the user from Project settings. The agent
//!    runs headless and read-only in the project root.
//! 2. **Activation.** The script it replies with becomes [`SCRIPT_FILE`] next
//!    to the project's `project.toml`, is made executable, and the project's
//!    `postCreate` hook is pointed at it — straight away, so worktrees are
//!    ready to run without the user doing anything. It then runs once in each
//!    worktree that was created while the agent was still writing, the one
//!    that triggered the run included.
//! 3. **Keeping up.** A project changes. Each run records what it was told
//!    to recreate ([`BASIS_FILE`]); when hydration later leaves out something
//!    that is not on that list, the agent is asked again and the script is
//!    replaced.
//! 4. **Proposal instead.** A run never overrides the user: with their own
//!    `postCreate` script, or an active script they have edited by hand, the
//!    reply is stored as [`PROPOSED_FILE`] and waits for their approval in
//!    Project settings.
//!
//! The outcome of the last run is kept on disk too, so a project the agent
//! found nothing to do for (or failed on) is not asked about again on every
//! worktree — only when the user asks.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use raum_core::agent::AgentKind;
use raum_core::config::EffectiveProjectConfig;
use raum_core::doppel::harness::HARNESSES;
use raum_core::worktree_setup::{
    LOG_FILE, PROPOSED_FILE, SCRIPT_FILE, SetupReply, parse_setup_reply, render_setup_command,
    setup_prompt, supports_setup,
};
use raum_hydration::{
    HookContext, HookPhase, HydrationPlan, LeftOutReason, plan_hydration, run_hook,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::state::AppHandleState;

/// Emitted with `{ "slug": … }` whenever a project's setup status changes.
pub const SETUP_CHANGED_EVENT: &str = "worktree-setup-changed";

/// How long the agent gets to read the project and answer.
const RUN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Maximum size of a final response eligible for activation.
const FINAL_RESPONSE_BYTES: u64 = 256 * 1024;

/// Where the outcome of the last run is kept, next to the scripts.
const OUTCOME_FILE: &str = "worktree-setup.outcome.json";

/// What the last run was written for, next to the scripts. A project changes:
/// when hydration starts leaving out something this does not list, the script
/// is out of date and the agent is asked again.
const BASIS_FILE: &str = "worktree-setup.basis.json";

/// Agents writing a setup script right now, by project slug. Dropping a task
/// handle does not stop it; the child process is `kill_on_drop` and ends with
/// the app.
#[derive(Debug, Default)]
pub struct SetupRuns {
    running: Mutex<HashMap<String, Run>>,
}

#[derive(Debug)]
struct Run {
    harness: AgentKind,
    /// Worktrees created while the agent is writing. They were made without
    /// the script, so it runs in each of them once it exists.
    waiting: Vec<PathBuf>,
}

/// How the last run ended, when it did not end in a proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
enum Outcome {
    /// The agent found nothing to do beyond hydration.
    NotNeeded,
    Failed {
        message: String,
    },
}

/// What the agent knew when it last ran, and what it wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Basis {
    /// The left-out paths the run was told to recreate.
    needs: Vec<String>,
    /// Fingerprint of the script raum put in use for that run. While the
    /// active script still matches it, nobody has edited it by hand and a
    /// newer run may replace it.
    script: Option<u64>,
}

impl Basis {
    /// Whether hydration now leaves out something the last run did not know.
    fn misses(&self, needs: &[String]) -> bool {
        needs.iter().any(|path| !self.needs.contains(path))
    }
}

fn read_basis(dir: &Path) -> Option<Basis> {
    let raw = std::fs::read_to_string(dir.join(BASIS_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_basis(dir: &Path, basis: &Basis) {
    let path = dir.join(BASIS_FILE);
    let result = serde_json::to_string(basis)
        .map_err(std::io::Error::other)
        .and_then(|json| std::fs::write(&path, json));
    if let Err(e) = result {
        tracing::warn!(path = %path.display(), error = %e, "worktree setup: basis not saved");
    }
}

/// FNV-1a. Only has to tell "the file raum wrote" from "edited since", and
/// has to give the same answer in every build, which `DefaultHasher` does not
/// promise.
fn fingerprint(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Whether the script in use is the one raum wrote, untouched since.
fn active_script_is_unedited(dir: &Path) -> bool {
    let written = read_basis(dir).and_then(|basis| basis.script);
    let current = std::fs::read_to_string(dir.join(SCRIPT_FILE))
        .ok()
        .map(|text| fingerprint(&text));
    written.is_some() && written == current
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SetupState {
    /// No script, and no run so far.
    None,
    /// An agent is writing one.
    Running,
    /// A script waits for the user's approval.
    Proposed,
    /// The approved script runs for every new worktree.
    Active,
    /// The agent found nothing to do.
    NotNeeded,
    /// The last run did not produce a script.
    Failed,
}

/// What Project settings shows about a project's setup script.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupStatus {
    pub state: SetupState,
    /// The proposed script, or else the active one.
    pub script: Option<String>,
    /// Absolute path of the approved script — the value of `postCreate` when
    /// it is active.
    pub script_path: String,
    /// The harness that is writing the script right now.
    pub harness: Option<String>,
    /// Why the last run failed.
    pub message: Option<String>,
    /// A `postCreate` script the user configured themselves. raum does not
    /// start an agent by itself while one is set.
    pub own_hook: Option<String>,
    /// Gitignored paths hydration leaves out that need recreating.
    pub needs_setup: Vec<String>,
}

fn project_dir(slug: &str) -> PathBuf {
    raum_core::paths::projects_dir().join(slug)
}

fn harness_name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::ClaudeCode => "Claude Code",
        AgentKind::Codex => "Codex",
        AgentKind::OpenCode => "OpenCode",
        AgentKind::Shell => "shell",
    }
}

/// Why a path was left out, in the words the agent is given.
fn reason_text(reason: LeftOutReason) -> &'static str {
    match reason {
        LeftOutReason::Excluded => "excluded by the user",
        LeftOutReason::Worktree => "another git worktree, not needed",
        LeftOutReason::Virtualenv => {
            "Python virtual environment: its scripts and editable installs point at the folder \
             it was created in, so it has to be recreated"
        }
    }
}

/// The left-out paths a script has to recreate.
fn needs_setup(plan: &HydrationPlan) -> Vec<String> {
    plan.left_out
        .iter()
        .filter(|entry| entry.reason == LeftOutReason::Virtualenv)
        .map(|entry| entry.path.clone())
        .collect()
}

fn effective(state: &AppHandleState, slug: &str) -> Result<EffectiveProjectConfig, String> {
    let store = state
        .config_store
        .lock()
        .map_err(|e| format!("config_store lock: {e}"))?;
    store
        .effective_project(slug)
        .map_err(|e| format!("effective_project: {e}"))?
        .ok_or_else(|| format!("project not found: {slug}"))
}

fn read_outcome(dir: &Path) -> Option<Outcome> {
    let raw = std::fs::read_to_string(dir.join(OUTCOME_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_outcome(dir: &Path, outcome: Option<&Outcome>) {
    let path = dir.join(OUTCOME_FILE);
    let result = match outcome {
        Some(outcome) => serde_json::to_string(outcome)
            .map_err(std::io::Error::other)
            .and_then(|json| std::fs::write(&path, json)),
        None => match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    };
    if let Err(e) = result {
        tracing::warn!(path = %path.display(), error = %e, "worktree setup: outcome not saved");
    }
}

/// Prefer the project's default harness if it can run setup and is installed.
/// Then try the eligible harnesses in the contract's order of preference.
fn pick_harness(project_default: Option<AgentKind>) -> Option<AgentKind> {
    pick_setup_harness(project_default, |kind| {
        which::which(kind.binary_name()).is_ok()
    })
}

fn pick_setup_harness(
    project_default: Option<AgentKind>,
    installed: impl Fn(AgentKind) -> bool,
) -> Option<AgentKind> {
    let eligible = |kind: &AgentKind| supports_setup(*kind) && installed(*kind);
    project_default
        .filter(eligible)
        .or_else(|| HARNESSES.iter().map(|h| h.kind()).find(eligible))
}

fn is_ours(hook: &str, script_path: &Path) -> bool {
    Path::new(hook) == script_path
}

/// Build the status from what is on disk and what is running. `plan` is
/// optional because computing it runs git; callers that have none pass `None`
/// and get an empty `needs_setup`.
fn status_of(
    runs: &SetupRuns,
    slug: &str,
    post_create: Option<&str>,
    plan: Option<&HydrationPlan>,
) -> SetupStatus {
    let dir = project_dir(slug);
    let script_path = dir.join(SCRIPT_FILE);
    let proposed = std::fs::read_to_string(dir.join(PROPOSED_FILE)).ok();
    let active = post_create.is_some_and(|hook| is_ours(hook, &script_path));
    let running = runs
        .running
        .lock()
        .ok()
        .and_then(|map| map.get(slug).map(|run| run.harness));
    let outcome = read_outcome(&dir);

    let state = if running.is_some() {
        SetupState::Running
    } else if proposed.is_some() {
        SetupState::Proposed
    } else if matches!(outcome, Some(Outcome::Failed { .. })) {
        SetupState::Failed
    } else if active {
        SetupState::Active
    } else if outcome == Some(Outcome::NotNeeded) {
        SetupState::NotNeeded
    } else {
        SetupState::None
    };
    let script = proposed.or_else(|| {
        active
            .then(|| std::fs::read_to_string(&script_path).ok())
            .flatten()
    });
    SetupStatus {
        state,
        script,
        script_path: script_path.to_string_lossy().into_owned(),
        harness: running.map(|kind| harness_name(kind).to_string()),
        message: match outcome {
            Some(Outcome::Failed { message }) => Some(message),
            _ => None,
        },
        own_hook: post_create
            .filter(|hook| !is_ours(hook, &script_path))
            .map(str::to_string),
        needs_setup: plan.map(needs_setup).unwrap_or_default(),
    }
}

fn emit_changed<R: Runtime>(app: &AppHandle<R>, slug: &str) {
    if let Err(e) = app.emit(SETUP_CHANGED_EVENT, serde_json::json!({ "slug": slug })) {
        tracing::warn!(slug, error = %e, "worktree-setup-changed emit failed");
    }
}

/// Start an agent for `slug` unless one is already running. `worktree` is a
/// worktree that was just created without the script and should get it once
/// it exists. Returns once the run is registered; the work happens on a
/// background task.
fn start<R: Runtime>(
    app: &AppHandle<R>,
    slug: &str,
    worktree: Option<PathBuf>,
) -> Result<(), String> {
    let state = app.state::<AppHandleState>();
    let eff = effective(&state, slug)?;
    let harness = pick_harness(eff.agent_defaults.default)
        .ok_or("Install Claude Code or Codex to generate the setup script in read-only mode.")?;
    {
        let mut running = state
            .worktree_setup
            .running
            .lock()
            .map_err(|e| format!("worktree setup lock: {e}"))?;
        if let Some(run) = running.get_mut(slug) {
            if let Some(path) = worktree.filter(|path| !run.waiting.contains(path)) {
                run.waiting.push(path);
            }
            return Ok(());
        }
        running.insert(
            slug.to_string(),
            Run {
                harness,
                waiting: worktree.into_iter().collect(),
            },
        );
    }
    // A new run replaces whatever the last one left: its outcome, and a
    // proposal nobody approved.
    let dir = project_dir(slug);
    write_outcome(&dir, None);
    let _ = std::fs::remove_file(dir.join(PROPOSED_FILE));
    emit_changed(app, slug);

    let app = app.clone();
    let slug = slug.to_string();
    tauri::async_runtime::spawn(async move {
        let plan = {
            let root = eff.root_path.clone();
            let manifest = eff.hydration.clone();
            tokio::task::spawn_blocking(move || plan_hydration(&root, &manifest))
                .await
                .map_err(|e| format!("hydration plan join: {e}"))
                .and_then(|plan| {
                    plan.map_err(|e| format!("Could not work out the hydration plan: {e}"))
                })
        };
        let needs = plan.as_ref().map(needs_setup).unwrap_or_default();
        let reply = match &plan {
            Ok(plan) => run(&eff, harness, plan).await,
            Err(e) => Err(e.clone()),
        };
        let state = app.state::<AppHandleState>();
        let waiting = state
            .worktree_setup
            .running
            .lock()
            .ok()
            .and_then(|mut running| running.remove(&slug))
            .map(|run| run.waiting)
            .unwrap_or_default();
        let dir = project_dir(&slug);
        // Unless this run puts a script in use, the one raum wrote earlier
        // (if any) is still the one in use.
        let mut written = read_basis(&dir).and_then(|basis| basis.script);
        let outcome = match reply {
            Ok(SetupReply::Script(script)) => adopt(&state, &slug, &script, waiting, &mut written)
                .await
                .err(),
            Ok(SetupReply::NotNeeded) => Some(Outcome::NotNeeded),
            Err(message) => Some(Outcome::Failed { message }),
        };
        if let Some(Outcome::Failed { message }) = &outcome {
            tracing::warn!(slug = %slug, %message, "worktree setup: run failed");
        }
        // Whatever the outcome, this is what the agent has now been asked
        // about — it is not asked again until the project needs more.
        write_basis(
            &dir,
            &Basis {
                needs,
                script: written,
            },
        );
        write_outcome(&dir, outcome.as_ref());
        emit_changed(&app, &slug);
    });
    Ok(())
}

/// Take the script the agent replied with. It goes into use at once — and
/// runs in the `waiting` worktrees — where that overrides nobody: the project
/// has no `postCreate` script yet, or the one in use is a script raum wrote
/// and nobody has edited since. Otherwise (the user's own script, or one they
/// changed by hand) it is stored as a proposal. `written` receives the
/// fingerprint of a script that was put in use.
async fn adopt(
    state: &AppHandleState,
    slug: &str,
    script: &str,
    waiting: Vec<PathBuf>,
    written: &mut Option<u64>,
) -> Result<(), Outcome> {
    let failed = |message: String| Outcome::Failed { message };
    let dir = project_dir(slug);
    std::fs::write(dir.join(PROPOSED_FILE), script)
        .map_err(|e| failed(format!("Could not save the script: {e}")))?;
    let eff = effective(state, slug).map_err(failed)?;
    let overrides_nobody = match eff.worktree.hooks.post_create.as_deref() {
        None => true,
        Some(hook) => is_ours(hook, &dir.join(SCRIPT_FILE)) && active_script_is_unedited(&dir),
    };
    if !overrides_nobody {
        return Ok(());
    }
    let hook = activate(state, slug).map_err(failed)?;
    *written = Some(fingerprint(script));

    let slug = slug.to_string();
    let root = eff.root_path;
    let timeout_secs = eff.worktree.hooks.timeout_secs;
    tokio::task::spawn_blocking(move || {
        run_waiting_hooks(&slug, &root, Path::new(&hook), timeout_secs, &waiting)
    })
    .await
    .map_err(|e| failed(format!("setup script join: {e}")))?
    .map_err(failed)
}

fn run_waiting_hooks(
    slug: &str,
    root: &Path,
    hook: &Path,
    timeout_secs: u32,
    waiting: &[PathBuf],
) -> Result<(), String> {
    let mut failures = Vec::new();
    for worktree in waiting.iter().filter(|path| path.is_dir()) {
        let branch = current_branch(worktree);
        let ctx = HookContext {
            project_slug: slug,
            project_root: root,
            worktree_path: worktree,
            branch: &branch,
        };
        if let Err(error) = run_hook(HookPhase::PostCreate, hook, &ctx, timeout_secs) {
            failures.push(format!("{}: {error}", worktree.display()));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "The setup script is active, but it failed in these worktrees:\n{}",
            failures.join("\n")
        ))
    }
}

/// Make the proposed script the project's `postCreate` hook. Returns the hook
/// value that was set.
fn activate(state: &AppHandleState, slug: &str) -> Result<String, String> {
    let dir = project_dir(slug);
    let proposed = dir.join(PROPOSED_FILE);
    let script = dir.join(SCRIPT_FILE);
    if !proposed.is_file() {
        return Err("There is no proposed script to approve.".to_string());
    }
    std::fs::rename(&proposed, &script).map_err(|e| format!("activate script: {e}"))?;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("make script executable: {e}"))?;
    let hook = script.to_string_lossy().into_owned();
    {
        let store = state
            .config_store
            .lock()
            .map_err(|e| format!("config_store lock: {e}"))?;
        let mut project = store
            .read_project(slug)
            .map_err(|e| format!("read_project: {e}"))?
            .ok_or_else(|| format!("project not found: {slug}"))?;
        project.worktree.hooks.post_create = Some(hook.clone());
        store
            .write_project(&project)
            .map_err(|e| format!("write_project: {e}"))?;
    }
    // A committed `.raum.toml` with its own `[worktree]` table replaces the
    // project's, hooks included — say so instead of looking active.
    let effective_hook = effective(state, slug)?.worktree.hooks.post_create;
    if effective_hook.as_deref() != Some(hook.as_str()) {
        return Err(format!(
            "The script is saved, but this repository's .raum.toml sets the worktree settings. \
             Add `postCreate = \"{hook}\"` to its [worktree.hooks] table to use it."
        ));
    }
    Ok(hook)
}

/// The branch checked out in `worktree`, for the script's `RAUM_BRANCH`.
fn current_branch(worktree: &Path) -> String {
    std::process::Command::new("git")
        .current_dir(worktree)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Have `harness` read the project and answer with a script.
async fn run(
    eff: &EffectiveProjectConfig,
    harness: AgentKind,
    plan: &HydrationPlan,
) -> Result<SetupReply, String> {
    let left_out: Vec<(String, String)> = plan
        .left_out
        .iter()
        .map(|entry| (entry.path.clone(), reason_text(entry.reason).to_string()))
        .collect();
    let prompt = setup_prompt(&plan.clone, &left_out);
    let response_dir = tempfile::tempdir()
        .map_err(|e| format!("Could not prepare the final response file: {e}"))?;
    let response_path = response_dir.path().join("final-reply");
    let command = render_setup_command(harness, &prompt, &response_path).ok_or_else(|| {
        format!(
            "{} cannot run unattended in read-only mode.",
            harness_name(harness)
        )
    })?;

    let dir = project_dir(&eff.slug);
    let log_path = dir.join(LOG_FILE);
    let err = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::File::create(&log_path))
        .map_err(|e| format!("Could not open the log file: {e}"))?;
    let out = if harness == AgentKind::ClaudeCode {
        std::fs::File::create(&response_path)
    } else {
        err.try_clone()
    }
    .map_err(|e| format!("Could not open the agent's output file: {e}"))?;

    // `exec` so the harness replaces the shell: a timeout then kills the agent
    // itself, not a wrapper around it.
    let mut child = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(format!("exec {command}"))
        .current_dir(&eff.root_path)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        // Not a pane: without these it would report hook events for whichever
        // pane raum itself was launched from.
        .env_remove("RAUM_SESSION")
        .env_remove("RAUM_EVENT_SOCK")
        .env("RAUM_WORKTREE_SETUP", "1")
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Could not start {}: {e}", harness_name(harness)))?;
    let status = match tokio::time::timeout(RUN_TIMEOUT, child.wait()).await {
        Ok(Ok(status)) => status,
        Ok(Err(e)) => return Err(format!("Waiting for the agent failed: {e}")),
        Err(_) => {
            let _ = child.kill().await;
            return Err(format!(
                "{} did not answer within {} minutes.",
                harness_name(harness),
                RUN_TIMEOUT.as_secs() / 60
            ));
        }
    };

    let parse_result = read_final_response(&response_path, harness, status.success());
    if harness == AgentKind::ClaudeCode
        && let Ok(mut response) = std::fs::File::open(&response_path)
        && let Ok(mut log) = std::fs::OpenOptions::new().append(true).open(&log_path)
    {
        let _ = std::io::copy(&mut response, &mut log);
    }
    let redact_path = log_path.clone();
    let _ = tokio::task::spawn_blocking(move || redact_log(&redact_path)).await;
    parse_result.map_err(|reason| {
        format!(
            "{} {reason}. Transcript: {}",
            harness_name(harness),
            log_path.display()
        )
    })
}

/// Redact credentials out of the run's transcript in place. On a harness
/// that cannot deny the agent its credential files, a tool call such as
/// `cat .env` lands in the transcript verbatim; raum keeps no copy of that.
fn redact_log(path: &Path) {
    let Ok(raw) = std::fs::read(path) else {
        return;
    };
    let text = String::from_utf8_lossy(&raw);
    let redacted = raum_core::doppel::redact_text(&text);
    if redacted != text
        && let Err(e) = std::fs::write(path, redacted)
    {
        tracing::warn!(path = %path.display(), error = %e, "worktree setup: log not redacted");
    }
}

fn read_final_response(
    path: &Path,
    harness: AgentKind,
    succeeded: bool,
) -> Result<SetupReply, &'static str> {
    use std::io::Read;
    if !succeeded {
        return Err("exited with an error");
    }
    let file = std::fs::File::open(path).map_err(|_| "finished without a final response")?;
    let mut response = String::new();
    file.take(FINAL_RESPONSE_BYTES + 1)
        .read_to_string(&mut response)
        .map_err(|_| "produced an unreadable final response")?;
    if response.len() as u64 > FINAL_RESPONSE_BYTES {
        return Err("produced an oversized final response");
    }
    let claude;
    let answer = match harness {
        AgentKind::ClaudeCode => {
            claude = serde_json::from_str::<serde_json::Value>(&response)
                .map_err(|_| "produced an invalid final response")?;
            if claude["type"] != "result"
                || claude["subtype"] != "success"
                || claude["is_error"] != false
            {
                return Err("did not return a successful final response");
            }
            claude["result"]
                .as_str()
                .ok_or("finished without a final response")?
        }
        AgentKind::Codex => &response,
        AgentKind::OpenCode | AgentKind::Shell => return Err("cannot run setup unattended"),
    };
    parse_setup_reply(answer).ok_or("finished without a script or a no-setup answer")
}

/// Start an agent by itself when `slug` needs a setup script it does not
/// have: hydration leaves out something that must be recreated, and no run
/// has been told about it yet. That is true the first time a project needs a
/// script, and again whenever the project grows something new to recreate (a
/// second virtual environment, say) — then the script is rewritten.
///
/// It is not started while the user has their own `postCreate` script or a
/// proposal is waiting for them, and not twice for the same needs: a run that
/// failed, or found nothing to do, is not repeated until the needs change.
///
/// `worktree` is the worktree whose creation prompted the check; it gets the
/// script as soon as it exists, as does every worktree created while the
/// agent is still writing. Never blocks and never fails the caller.
pub fn maybe_start<R: Runtime>(app: &AppHandle<R>, slug: &str, worktree: Option<PathBuf>) {
    let app = app.clone();
    let slug = slug.to_string();
    tauri::async_runtime::spawn(async move {
        let eff = match effective(&app.state::<AppHandleState>(), &slug) {
            Ok(eff) => eff,
            Err(e) => {
                tracing::debug!(slug = %slug, error = %e, "worktree setup: skipped");
                return;
            }
        };
        let dir = project_dir(&slug);
        let own_hook = eff
            .worktree
            .hooks
            .post_create
            .as_deref()
            .is_some_and(|hook| !is_ours(hook, &dir.join(SCRIPT_FILE)));
        if own_hook || dir.join(PROPOSED_FILE).exists() {
            return;
        }
        let root = eff.root_path.clone();
        let manifest = eff.hydration.clone();
        let plan = tokio::task::spawn_blocking(move || plan_hydration(&root, &manifest)).await;
        let Ok(Ok(plan)) = plan else { return };
        if !asks_for_a_run(read_basis(&dir).as_ref(), &dir, &needs_setup(&plan)) {
            return;
        }
        if let Err(e) = start(&app, &slug, worktree) {
            tracing::info!(slug = %slug, error = %e, "worktree setup: agent not started");
        }
    });
}

/// Whether the project needs something no run has been told about. `basis` is
/// what the last run knew; without one, a script or an outcome left by an
/// earlier version of raum counts as covering what is needed today.
fn asks_for_a_run(basis: Option<&Basis>, dir: &Path, needs: &[String]) -> bool {
    match basis {
        Some(basis) => basis.misses(needs),
        None => {
            !needs.is_empty() && !dir.join(SCRIPT_FILE).exists() && !dir.join(OUTCOME_FILE).exists()
        }
    }
}

/* ---------- commands ---------- */

/// Status of the project's setup script, for Project settings.
#[tauri::command]
pub async fn worktree_setup_status(
    state: tauri::State<'_, AppHandleState>,
    slug: String,
) -> Result<SetupStatus, String> {
    let eff = effective(&state, &slug)?;
    let root = eff.root_path.clone();
    let manifest = eff.hydration.clone();
    let plan = tokio::task::spawn_blocking(move || plan_hydration(&root, &manifest))
        .await
        .ok()
        .and_then(Result::ok);
    Ok(status_of(
        &state.worktree_setup,
        &slug,
        eff.worktree.hooks.post_create.as_deref(),
        plan.as_ref(),
    ))
}

/// Have an agent write (or rewrite) the setup script. The user's call, so it
/// runs even when an earlier run decided nothing was needed.
#[tauri::command]
pub fn worktree_setup_generate(app: tauri::AppHandle, slug: String) -> Result<(), String> {
    start(&app, &slug, None)
}

/// Approve a proposed script (one written while the user had their own
/// `postCreate`, or had edited the active script): from now on it runs for every new worktree of the
/// project. Returns the `postCreate` value that was set.
#[tauri::command(async)]
pub fn worktree_setup_approve(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppHandleState>,
    slug: String,
) -> Result<String, String> {
    let dir = project_dir(&slug);
    let proposed = std::fs::read_to_string(dir.join(PROPOSED_FILE)).ok();
    let result = activate(&state, &slug);
    if let Some(script) = proposed.filter(|_| result.is_ok()) {
        // Approved as written: from here on raum may keep it up to date.
        let mut basis = read_basis(&dir).unwrap_or_default();
        basis.script = Some(fingerprint(&script));
        write_basis(&dir, &basis);
    }
    write_outcome(&dir, None);
    emit_changed(&app, &slug);
    result
}

/// Throw the proposed script away. An approved script stays as it is.
#[tauri::command(async)]
pub fn worktree_setup_discard(app: tauri::AppHandle, slug: String) -> Result<(), String> {
    match std::fs::remove_file(project_dir(&slug).join(PROPOSED_FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("discard script: {e}"));
        }
        _ => {}
    }
    emit_changed(&app, &slug);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use raum_hydration::LeftOut;

    #[test]
    fn a_failed_hook_does_not_skip_the_next_waiting_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let hook = dir.path().join("setup");
        std::fs::write(&hook, "#!/bin/sh\ncase \"$RAUM_WORKTREE_PATH\" in */first) exit 1 ;; esac\nprintf ready > setup-marker\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
        let error = run_waiting_hooks(
            "test",
            dir.path(),
            &hook,
            5,
            &[first.clone(), second.clone()],
        )
        .unwrap_err();
        assert!(error.contains(first.to_str().unwrap()));
        assert!(!error.contains(second.to_str().unwrap()));
        assert_eq!(
            std::fs::read_to_string(second.join("setup-marker")).unwrap(),
            "ready"
        );
    }

    #[test]
    fn the_transcript_keeps_no_credential_the_agent_read() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join(LOG_FILE);
        std::fs::write(
            &log,
            "exec cat .env\nOPENAI_API_KEY=sk-proj-synthetic0123456789abcdefABCDEF\nuv sync --frozen\n",
        )
        .unwrap();
        redact_log(&log);
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(!text.contains("sk-proj-synthetic"), "{text}");
        assert!(text.contains("OPENAI_API_KEY="), "{text}");
        assert!(text.contains("uv sync --frozen"), "{text}");
        // A missing log is not an error.
        redact_log(&dir.path().join("missing.log"));
    }

    #[test]
    fn setup_harness_selection_excludes_opencode_even_when_it_is_the_default() {
        use AgentKind::{ClaudeCode, Codex, OpenCode, Shell};

        assert_eq!(
            pick_setup_harness(Some(OpenCode), |kind| kind != ClaudeCode),
            Some(Codex)
        );
        assert_eq!(
            pick_setup_harness(Some(OpenCode), |kind| kind == OpenCode),
            None
        );
        assert_eq!(pick_setup_harness(Some(Codex), |_| true), Some(Codex));
        assert_eq!(pick_setup_harness(Some(Shell), |_| true), Some(ClaudeCode));
    }

    #[test]
    fn setup_consumes_only_a_successful_final_response() {
        let dir = tempfile::tempdir().unwrap();
        let reply = dir.path().join("final");
        let text = "RAUM_SETUP_SCRIPT_BEGIN\nprintf ready\nRAUM_SETUP_SCRIPT_END";
        let result = serde_json::json!({
            "type": "result", "subtype": "success", "is_error": false, "result": text
        });
        std::fs::write(&reply, result.to_string()).unwrap();
        assert!(matches!(
            read_final_response(&reply, AgentKind::ClaudeCode, true),
            Ok(SetupReply::Script(_))
        ));
        assert!(read_final_response(&reply, AgentKind::ClaudeCode, false).is_err());
        let diagnostic = serde_json::json!({
            "type": "result", "subtype": "error_during_execution", "is_error": true, "result": text
        });
        std::fs::write(&reply, diagnostic.to_string()).unwrap();
        assert!(read_final_response(&reply, AgentKind::ClaudeCode, true).is_err());
        std::fs::write(&reply, text).unwrap();
        assert!(read_final_response(&reply, AgentKind::ClaudeCode, true).is_err());
        assert!(matches!(
            read_final_response(&reply, AgentKind::Codex, true),
            Ok(SetupReply::Script(_))
        ));
        assert!(read_final_response(&reply, AgentKind::Codex, false).is_err());
    }

    #[test]
    fn only_paths_that_must_be_recreated_call_for_a_script() {
        let plan = HydrationPlan {
            left_out: vec![
                LeftOut {
                    path: ".raum/feat".into(),
                    reason: LeftOutReason::Worktree,
                },
                LeftOut {
                    path: "tmp".into(),
                    reason: LeftOutReason::Excluded,
                },
                LeftOut {
                    path: "api/.venv".into(),
                    reason: LeftOutReason::Virtualenv,
                },
            ],
            ..HydrationPlan::default()
        };
        assert_eq!(needs_setup(&plan), vec!["api/.venv"]);
        assert!(needs_setup(&HydrationPlan::default()).is_empty());
    }

    #[test]
    fn outcome_round_trips_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_outcome(dir.path()), None);
        let failed = Outcome::Failed {
            message: "no answer".into(),
        };
        write_outcome(dir.path(), Some(&failed));
        assert_eq!(read_outcome(dir.path()), Some(failed));
        write_outcome(dir.path(), Some(&Outcome::NotNeeded));
        assert_eq!(read_outcome(dir.path()), Some(Outcome::NotNeeded));
        write_outcome(dir.path(), None);
        assert_eq!(read_outcome(dir.path()), None);
        // Clearing what is not there is not an error.
        write_outcome(dir.path(), None);
    }

    #[test]
    fn the_agent_is_asked_once_per_set_of_needs() {
        let dir = tempfile::tempdir().unwrap();
        let venv = vec![".venv".to_string()];
        let two = vec![".venv".to_string(), "api/.venv".to_string()];

        // A project started from scratch needs nothing yet, and nothing is
        // settled by that: the day it gets a virtualenv, the agent runs.
        assert!(!asks_for_a_run(None, dir.path(), &[]));
        assert!(asks_for_a_run(None, dir.path(), &venv));

        // Once a run knew about `.venv`, it is not repeated — whether it
        // wrote a script, found nothing to do, or failed.
        let basis = Basis {
            needs: venv.clone(),
            script: None,
        };
        assert!(!asks_for_a_run(Some(&basis), dir.path(), &venv));
        assert!(!asks_for_a_run(Some(&basis), dir.path(), &[]));
        // The project grows a second environment: the script is out of date.
        assert!(asks_for_a_run(Some(&basis), dir.path(), &two));
    }

    #[test]
    fn a_script_from_before_the_basis_existed_counts_as_current() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(SCRIPT_FILE), "#!/bin/sh\n").unwrap();
        assert!(!asks_for_a_run(None, dir.path(), &[".venv".to_string()]));
    }

    #[test]
    fn only_an_untouched_script_may_be_replaced_unasked() {
        let dir = tempfile::tempdir().unwrap();
        let script = "#!/bin/sh\nuv sync --frozen\n";
        std::fs::write(dir.path().join(SCRIPT_FILE), script).unwrap();
        // No record of raum having written it: treat it as the user's.
        assert!(!active_script_is_unedited(dir.path()));

        write_basis(
            dir.path(),
            &Basis {
                needs: vec![".venv".into()],
                script: Some(fingerprint(script)),
            },
        );
        assert!(active_script_is_unedited(dir.path()));

        std::fs::write(dir.path().join(SCRIPT_FILE), format!("{script}echo mine\n")).unwrap();
        assert!(!active_script_is_unedited(dir.path()));
    }

    #[test]
    fn a_hook_is_ours_only_when_it_is_the_approved_script() {
        let script = Path::new("/cfg/projects/p/worktree-setup.sh");
        assert!(is_ours("/cfg/projects/p/worktree-setup.sh", script));
        assert!(!is_ours("scripts/post-worktree.sh", script));
    }
}
