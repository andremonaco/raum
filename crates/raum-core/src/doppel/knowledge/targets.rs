//! Log targets (plan 60 §3.5): where doppel may count errors. A target is
//! typed, a provider and scope values, and its command is built by code
//! from a fixed template, never taken from a model or a chat. Every scope
//! value passes [`scope_value_ok`], and the built command still has to pass
//! [`validate_probe`]. What a fetch returns goes straight into the log
//! reducer (`doppel/logs.rs`); no line of it reaches a look.
//!
//! A target comes to exist in two ways here: a chat turn's `probe` op that
//! reads logs becomes a proposal ([`Knowledge::propose_log_target`]). A
//! probe that read logs stays paused ([`Knowledge::pause_log_reads`]); the
//! part-based proposal below asks again. A proposal is allowed only from
//! the check question
//! ([`Knowledge::allow_target`], called by `answer_checks`), never by a
//! model, whatever `observe` says. A model's `forget` never removes one.
//! A target for a part of the project model (plan 60 §3.9) is proposed by
//! code from the part ([`Knowledge::propose_target_for_part`]), and waits
//! for the same click. Azure targets read fixed query shapes (`azure.rs`).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Knowledge, ProbeStatus, is_log_read, validate_probe};
use crate::doppel::logs::LogFormat;
use crate::doppel::origin::Origin;
use crate::doppel::understanding::scope_value_ok;

mod azure;
pub use azure::{
    AzureShape, EXCEPTION_ROWS, MAX_AZURE_HOURS, MAX_AZURE_WINDOW_MS, NO_WORKSPACE_ID,
    REQUEST_ROWS, WORKSPACE_NOT_FOUND, check_lookup, failure_reason, is_guid, workspace_id_of,
    workspace_lookup,
};

/// Targets that are not denied, per project.
pub const MAX_LOG_TARGETS: usize = 3;
/// Targets kept at all, denied ones included (so they are not proposed
/// again).
pub const MAX_LOG_TARGETS_KEPT: usize = 12;
/// Lines one fetch of a new target reads at most.
pub const DEFAULT_TAIL: u32 = 5000;
/// The window a target's question shows, and its first fetch reads.
pub const FIRST_WINDOW_MS: u64 = 60 * 60 * 1000;

/// Where a target's lines come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogProvider {
    /// `kubectl logs`; scope `context`?, `namespace`?, `workload`,
    /// `container`?.
    #[default]
    Kubernetes,
    /// `fly logs --no-tail`; scope `app`.
    Fly,
    /// `az monitor app-insights query`, two fixed shapes; scope `app`
    /// (the component's name), `resource_group`, `role`?.
    AppInsights,
    /// `az monitor log-analytics query`, the same shapes over its `App*`
    /// tables; scope `workspace_id` (looked up from `name` and
    /// `resource_group` before the first read), `role`?.
    LogAnalytics,
}

/// Where a target's proposal came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetOrigin {
    /// The developer asked for it in the chat.
    #[default]
    Chat,
    /// An owner-confirmed commitment needs it.
    Commitment,
    /// A probe that read log lines.
    Probe,
    /// A part of the project model (plan 25) code can read errors from.
    Understanding,
}

/// Ceilings a fetch may only narrow: a target converted from a probe never
/// reads further back, or more lines, than the probe did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_s: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tail: Option<u32>,
}

impl LogLimits {
    /// What a new target reads at most.
    #[must_use]
    pub fn new_target() -> Self {
        Self {
            since_s: None,
            tail: Some(DEFAULT_TAIL),
        }
    }
}

/// One command a fetch runs, and how its lines look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetch {
    pub argv: Vec<String>,
    pub format: LogFormat,
}

/// A place doppel may count errors in.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogTarget {
    pub id: String,
    pub provider: LogProvider,
    pub scope: BTreeMap<String, String>,
    pub limits: LogLimits,
    /// Code-made: "deploy/web in namespace app", "fly app web".
    pub label: String,
    pub status: ProbeStatus,
    pub origin: TargetOrigin,
    /// The GitHub deployment environment, for deploy markers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    /// Tell at once: the owner asked, or a commitment needs it.
    pub notify: bool,
    pub created_at_ms: u64,
    /// The end of what was read so far.
    pub covered_until_ms: u64,
    pub last_deploy_ms: u64,
    /// The check question it is asked in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set: Option<String>,
    /// The paused probe it stands for, and that probe's command (for the
    /// question's note). Settling the target settles the probe.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    /// Who allowed it: the developer's click, never a model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_by: Option<Origin>,
    /// The project model's part (its entry id) it reads errors for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
    /// Why its reads fail, code-made, after [`FAILING_AFTER`] failed reads
    /// in a row (or a workspace id that could not be found); one good read
    /// clears it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failing: Option<String>,
    /// Failed reads in a row.
    #[serde(skip_serializing_if = "is_zero")]
    pub failures: u32,
    /// When the workspace-id lookup last ran without finding one: tried
    /// again a day later.
    #[serde(skip_serializing_if = "is_zero_ms")]
    pub lookup_tried_ms: u64,
}

/// Failed reads in a row before a target says why.
pub const FAILING_AFTER: u32 = 3;

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_ms(n: &u64) -> bool {
    *n == 0
}

impl LogProvider {
    /// Application Insights or Log Analytics.
    #[must_use]
    pub fn is_azure(self) -> bool {
        matches!(self, Self::AppInsights | Self::LogAnalytics)
    }

    /// Whether the scope is complete enough to keep a target of this
    /// provider, every value passing the charset.
    pub fn check_scope(self, scope: &BTreeMap<String, String>) -> Result<(), String> {
        if let Some((key, _)) = scope.iter().find(|(_, v)| !scope_value_ok(v)) {
            return Err(format!("its {key} is not a value raum puts into a command"));
        }
        if self.is_azure() {
            azure::check_scope(self, scope)
        } else {
            self.fetches(scope, &LogLimits::new_target(), 0, FIRST_WINDOW_MS)
                .map(|_| ())
        }
    }

    /// The commands one fetch of `since_ms..until_ms` runs: one for
    /// Kubernetes and Fly, two for Azure (exceptions, then requests). `Err`
    /// when the scope is incomplete or a value fails the charset.
    pub fn fetches(
        self,
        scope: &BTreeMap<String, String>,
        limits: &LogLimits,
        since_ms: u64,
        until_ms: u64,
    ) -> Result<Vec<Fetch>, String> {
        if let Some((key, _)) = scope.iter().find(|(_, v)| !scope_value_ok(v)) {
            return Err(format!("its {key} is not a value raum puts into a command"));
        }
        let get = |key: &str| scope.get(key).map(String::as_str);
        match self {
            Self::Kubernetes => {
                let workload = get("workload").ok_or("it names no workload")?;
                let window_s = until_ms.saturating_sub(since_ms).div_ceil(1000).max(1);
                let secs = limits.since_s.map_or(window_s, |s| window_s.min(s.max(1)));
                let tail = limits.tail.unwrap_or(DEFAULT_TAIL).min(DEFAULT_TAIL);
                let mut argv = vec!["kubectl".to_string()];
                if let Some(context) = get("context") {
                    argv.extend(["--context".to_string(), context.to_string()]);
                }
                if let Some(ns) = get("namespace") {
                    argv.extend(["-n".to_string(), ns.to_string()]);
                }
                argv.extend(["logs".to_string(), workload.to_string()]);
                if let Some(container) = get("container") {
                    argv.extend(["-c".to_string(), container.to_string()]);
                }
                argv.extend([
                    format!("--since={secs}s"),
                    format!("--tail={tail}"),
                    "--timestamps".to_string(),
                ]);
                Ok(vec![Fetch {
                    argv,
                    format: LogFormat::Kubernetes,
                }])
            }
            Self::Fly => {
                let app = get("app").ok_or("it names no app")?;
                Ok(vec![Fetch {
                    argv: ["fly", "logs", "--no-tail", "-a", app]
                        .map(String::from)
                        .to_vec(),
                    format: LogFormat::Fly,
                }])
            }
            Self::AppInsights | Self::LogAnalytics => {
                azure::fetches(self, scope, since_ms, until_ms)
            }
        }
    }

    /// The runner's last check before it spawns a fetch: the command passes
    /// [`validate_probe`] as it is, is this provider's program, and reads
    /// logs. An Azure fetch never passes `validate_probe` (it runs a
    /// query); it has to be byte-equal to what code builds instead.
    pub fn check_fetch(
        self,
        scope: &BTreeMap<String, String>,
        argv: &[String],
    ) -> Result<(), String> {
        let program = match self {
            Self::Kubernetes => "kubectl",
            Self::Fly => "fly",
            Self::AppInsights | Self::LogAnalytics => {
                return azure::check_fetch(self, scope, argv);
            }
        };
        if argv.first().map(String::as_str) != Some(program) {
            return Err(format!("a {program} target runs only `{program}`"));
        }
        let checked = validate_probe(&argv.join(" "))?;
        if checked != argv {
            return Err("the command does not read back as it was built".to_string());
        }
        if !is_log_read(argv) {
            return Err("the command does not read logs".to_string());
        }
        Ok(())
    }
}

impl LogTarget {
    /// The command its first fetch runs, as the question shows it; for a
    /// Log Analytics target without its workspace id, the lookup that runs
    /// first.
    #[must_use]
    pub fn command(&self) -> String {
        if self.provider == LogProvider::LogAnalytics && !self.scope.contains_key("workspace_id") {
            return workspace_lookup(&self.scope)
                .map(|argv| argv.join(" "))
                .unwrap_or_default();
        }
        self.provider
            .fetches(&self.scope, &self.limits, 0, FIRST_WINDOW_MS)
            .ok()
            .and_then(|f| f.into_iter().next())
            .map(|f| f.argv.join(" "))
            .unwrap_or_default()
    }
}

/// What a log-reading argv says, in the template's terms: where it reads.
/// Its other flags are not carried over.
#[derive(Debug, Clone, Default)]
struct LogRead {
    provider: LogProvider,
    scope: BTreeMap<String, String>,
}

impl LogRead {
    fn target(&self) -> LogTarget {
        LogTarget {
            provider: self.provider,
            scope: self.scope.clone(),
            limits: LogLimits::new_target(),
            label: log_target_label(self.provider, &self.scope),
            ..LogTarget::default()
        }
    }
}

/// "deploy/web in namespace app (context prod)", "fly app web",
/// "Application Insights `web-ai`": a target's label, made by code.
#[must_use]
pub fn log_target_label(provider: LogProvider, scope: &BTreeMap<String, String>) -> String {
    let get = |k: &str| scope.get(k).map_or("", String::as_str);
    match provider {
        LogProvider::Kubernetes => {
            let mut out = get("workload").to_string();
            if !get("container").is_empty() {
                let _ = write!(out, " container {}", get("container"));
            }
            if !get("namespace").is_empty() {
                let _ = write!(out, " in namespace {}", get("namespace"));
            }
            if !get("context").is_empty() {
                let _ = write!(out, " (context {})", get("context"));
            }
            out
        }
        LogProvider::Fly => format!("fly app {}", get("app")),
        LogProvider::AppInsights | LogProvider::LogAnalytics => {
            let name = if provider == LogProvider::AppInsights {
                format!("Application Insights `{}`", get("app"))
            } else if get("name").is_empty() {
                format!("Log Analytics workspace `{}`", get("workspace_id"))
            } else {
                format!("Log Analytics workspace `{}`", get("name"))
            };
            if get("role").is_empty() {
                name
            } else {
                format!("{name} (role {})", get("role"))
            }
        }
    }
}

/// One flag and its value, whether written `--flag value` or
/// `--flag=value`. Advances `i` past what it took.
fn flag_value<'a>(args: &'a [String], i: &mut usize, flag: &'a str) -> Option<&'a str> {
    if let Some((_, v)) = flag.split_once('=') {
        return Some(v);
    }
    let v = args.get(*i)?;
    *i += 1;
    Some(v.as_str())
}

/// Read a log command (one that passed [`validate_probe`]) into the
/// template's terms. `Err` when no target can be built from it at all.
fn read_log_command(argv: &[String]) -> Result<LogRead, String> {
    let Some((program, args)) = argv.split_first() else {
        return Err("empty command".to_string());
    };
    match program.as_str() {
        "kubectl" => read_kubectl(args),
        "fly" | "flyctl" => read_fly(args),
        "journalctl" => Err("journalctl reads only this computer".to_string()),
        "az" => azure::read_az(args),
        other => Err(format!(
            "counting errors from `{other}` is not supported yet"
        )),
    }
}

fn read_kubectl(args: &[String]) -> Result<LogRead, String> {
    let mut read = LogRead::default();
    let mut words: Vec<&str> = Vec::new();
    let mut selector: Option<&str> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        i += 1;
        if !arg.starts_with('-') {
            words.push(arg);
            continue;
        }
        let name = arg.split_once('=').map_or(arg, |(f, _)| f);
        let set = |read: &mut LogRead, key: &str, v: Option<&str>| {
            read.scope
                .entry(key.to_string())
                .or_insert_with(|| v.unwrap_or_default().to_string());
        };
        match name {
            "--context" => set(&mut read, "context", flag_value(args, &mut i, arg)),
            "-n" | "--namespace" => set(&mut read, "namespace", flag_value(args, &mut i, arg)),
            "-c" | "--container" => set(&mut read, "container", flag_value(args, &mut i, arg)),
            "--since" | "--tail" => {
                let _ = flag_value(args, &mut i, arg);
            }
            "-l" | "--selector" => selector = flag_value(args, &mut i, arg),
            _ => {
                // `--previous`, `--all-containers`, `--cluster`, …: the
                // template has none of them. A flag's value goes with it.
                if !arg.contains('=') && super::VALUE_FLAGS.contains(&arg) {
                    i += 1;
                }
            }
        }
    }
    if words.first() != Some(&"logs") {
        return Err("it is not `kubectl logs`".to_string());
    }
    match &words[1..] {
        [workload] => {
            read.scope
                .insert("workload".to_string(), (*workload).to_string());
        }
        [] => {
            // `-l app=web` names the app; its usual deployment is the
            // closest the template can read, asked before it runs.
            let name = selector
                .filter(|s| !s.contains(','))
                .and_then(|s| s.split_once('='))
                .filter(|(k, _)| {
                    matches!(
                        *k,
                        "app" | "app.kubernetes.io/name" | "app.kubernetes.io/instance"
                    )
                })
                .map(|(_, v)| v)
                .ok_or("it names no workload")?;
            read.scope
                .insert("workload".to_string(), format!("deploy/{name}"));
        }
        [_, ..] => {
            read.scope
                .insert("workload".to_string(), words[1].to_string());
        }
    }
    if let Some((key, _)) = read.scope.iter().find(|(_, v)| !scope_value_ok(v)) {
        return Err(format!("its {key} is not a value raum puts into a command"));
    }
    Ok(read)
}

fn read_fly(args: &[String]) -> Result<LogRead, String> {
    let mut read = LogRead {
        provider: LogProvider::Fly,
        ..LogRead::default()
    };
    let mut words: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        i += 1;
        if !arg.starts_with('-') {
            words.push(arg);
            continue;
        }
        let name = arg.split_once('=').map_or(arg, |(f, _)| f);
        match name {
            "-a" | "--app" => {
                let v = flag_value(args, &mut i, arg).unwrap_or_default();
                read.scope
                    .entry("app".to_string())
                    .or_insert_with(|| v.to_string());
            }
            _ => {
                if !arg.contains('=') && super::VALUE_FLAGS.contains(&arg) {
                    i += 1;
                }
            }
        }
    }
    if words != ["logs"] {
        return Err("it is not `fly logs`".to_string());
    }
    let app = read.scope.get("app").ok_or("it names no app")?;
    if !scope_value_ok(app) {
        return Err("its app is not a value raum puts into a command".to_string());
    }
    Ok(read)
}

/// A chat turn's log read, as the argv a proposal is built from: a command
/// that passes [`validate_probe`] and reads logs, or an Azure log query.
/// The latter never passes `validate_probe` (it runs KQL); a proposal takes
/// only where it reads from it, never its query. `None` for anything else.
#[must_use]
pub fn log_read_argv(command: &str) -> Option<Vec<String>> {
    if let Ok(argv) = validate_probe(command) {
        return is_log_read(&argv).then_some(argv);
    }
    let argv = super::split_words(command.trim()).ok()?;
    let (program, args) = argv.split_first()?;
    (program == "az" && is_log_read(&argv) && azure::read_az(args).is_ok()).then_some(argv)
}

/// `t` + six hex characters of `text`, not yet used by a target.
fn target_id(k: &Knowledge, text: &str) -> String {
    let mut salt = 0u32;
    loop {
        let digest = Sha256::new()
            .chain_update(text.as_bytes())
            .chain_update(salt.to_le_bytes())
            .finalize();
        let id = digest.iter().take(3).fold("t".to_string(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
        if !k.log_targets.iter().any(|t| t.id == id) && !k.probes.iter().any(|p| p.id == id) {
            return id;
        }
        salt += 1;
    }
}

impl Knowledge {
    /// The targets that are not denied.
    pub fn live_targets(&self) -> impl Iterator<Item = &LogTarget> {
        self.log_targets
            .iter()
            .filter(|t| t.status != ProbeStatus::Denied)
    }

    /// The allowed targets.
    pub fn allowed_targets(&self) -> impl Iterator<Item = &LogTarget> {
        self.log_targets
            .iter()
            .filter(|t| t.status == ProbeStatus::Allowed)
    }

    /// Store `target` as new: refused for one that reads the same place as
    /// a kept one (a denied one included: the owner said no), or past
    /// [`MAX_LOG_TARGETS`].
    fn add_target(&mut self, mut target: LogTarget, now: u64) -> Result<String, String> {
        target.provider.check_scope(&target.scope)?;
        if let Some(same) = self
            .log_targets
            .iter()
            .find(|t| t.provider == target.provider && t.scope == target.scope)
        {
            return Err(if same.status == ProbeStatus::Denied {
                "you said no to reading this".to_string()
            } else {
                "doppel already has this one".to_string()
            });
        }
        if self.live_targets().count() >= MAX_LOG_TARGETS {
            return Err(format!(
                "a project has at most {MAX_LOG_TARGETS} places doppel reads errors from"
            ));
        }
        if self.log_targets.len() >= MAX_LOG_TARGETS_KEPT
            && let Some(at) = self
                .log_targets
                .iter()
                .position(|t| t.status == ProbeStatus::Denied)
        {
            self.log_targets.remove(at);
        }
        let id = target_id(self, &format!("{:?}{:?}", target.provider, target.scope));
        target.id.clone_from(&id);
        target.created_at_ms = now;
        self.log_targets.push(target);
        Ok(id)
    }

    /// A chat turn asked to read logs (`argv` passed [`validate_probe`] and
    /// [`is_log_read`]): a proposal built from where it reads, never from
    /// its other flags, waiting for the check question whatever `observe`
    /// says. Returns its id, or why not.
    pub fn propose_log_target(
        &mut self,
        argv: &[String],
        origin: TargetOrigin,
        now: u64,
    ) -> Result<String, String> {
        let read = read_log_command(argv)?;
        let mut target = read.target();
        target.status = ProbeStatus::Proposed;
        target.origin = origin;
        target.notify = origin == TargetOrigin::Chat;
        self.add_target(target, now)
    }

    /// A target for part `part_id` of the project model, built by code
    /// from the part ([`crate::doppel::duty::operate::observe`]): always a
    /// proposal waiting for the check question, never allowed here, whatever
    /// `observe` says. Refused when one is kept for the part or the place
    /// (a denied one included), or past [`MAX_LOG_TARGETS`].
    pub fn propose_target_for_part(
        &mut self,
        part_id: &str,
        p: crate::doppel::duty::operate::TargetProposal,
        now: u64,
    ) -> Result<String, String> {
        if self
            .log_targets
            .iter()
            .any(|t| t.part.as_deref() == Some(part_id))
        {
            return Err("doppel already has one for this part".to_string());
        }
        let target = LogTarget {
            provider: p.provider,
            label: log_target_label(p.provider, &p.scope),
            scope: p.scope,
            limits: LogLimits::new_target(),
            status: ProbeStatus::Proposed,
            origin: TargetOrigin::Understanding,
            part: Some(part_id.to_string()),
            ..LogTarget::default()
        };
        self.add_target(target, now)
    }

    /// The owner allowed target `id` in the check question: its command is
    /// built and checked again (for a Log Analytics target without its
    /// workspace id, the lookup that runs first), then it is allowed by
    /// their click and the probe it stands for is dropped. Called only from
    /// `answer_checks`.
    pub fn allow_target(&mut self, id: &str, now: u64) -> Result<(), String> {
        let _ = now;
        let target = self
            .log_targets
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or("doppel no longer has that")?;
        let checked = if target.provider == LogProvider::LogAnalytics
            && !target.scope.contains_key("workspace_id")
        {
            workspace_lookup(&target.scope)
                .ok_or_else(|| "it names no workspace".to_string())
                .and_then(|argv| check_lookup(&target.scope, &argv))
        } else {
            target
                .provider
                .fetches(&target.scope, &target.limits, 0, FIRST_WINDOW_MS)
                .and_then(|fetches| {
                    fetches
                        .iter()
                        .try_for_each(|f| target.provider.check_fetch(&target.scope, &f.argv))
                })
        };
        if let Err(why) = checked {
            target.status = ProbeStatus::Denied;
            return Err(why);
        }
        target.status = ProbeStatus::Allowed;
        target.allowed_by = Some(Origin::DeveloperClick);
        if let Some(probe) = target.probe.take() {
            self.probes.retain(|p| p.id != probe);
        }
        Ok(())
    }

    /// The owner said no to target `id` (Not these, Leave out, or in its
    /// settings): denied, and so is the probe it stands for. Kept, so it is
    /// not proposed again.
    pub fn deny_target(&mut self, id: &str) -> bool {
        let Some(target) = self.log_targets.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        target.status = ProbeStatus::Denied;
        let probe = target.probe.clone();
        if let Some(p) = probe.and_then(|id| self.probes.iter_mut().find(|p| p.id == id)) {
            p.status = ProbeStatus::Denied;
        }
        true
    }

    /// The owner removed target `id` in the project's settings: gone, as
    /// is the probe it stood for. Only the owner's click does this; a
    /// model's `forget` never reaches a target.
    pub fn remove_target(&mut self, id: &str) -> bool {
        let Some(at) = self.log_targets.iter().position(|t| t.id == id) else {
            return false;
        };
        let target = self.log_targets.remove(at);
        if let Some(probe) = target.probe {
            self.probes.retain(|p| p.id != probe);
        }
        true
    }
}

#[cfg(test)]
mod tests;
