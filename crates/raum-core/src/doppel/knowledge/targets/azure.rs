//! Azure Application Insights and Log Analytics as log targets (plan 60
//! §3.9). A read is one of two fixed query shapes ([`AzureShape`]) built by
//! code from the target's scope and the window; nothing a model or a chat
//! wrote ever reaches a query. The runner checks every argv right before it
//! runs ([`check_fetch`]): it has to be byte-equal to what code builds for
//! the window it names. `validate_probe` does not change for any of it:
//! `query` is not a read verb there and the query flags stay unknown, so no
//! probe can ever run KQL.
//!
//! Flags checked against `az monitor app-insights query --help` (extension
//! `application-insights`) and `az monitor log-analytics query --help`
//! (extension `log-analytics`) on azure-cli 2.81.0.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::{Fetch, LogProvider, LogRead};
use crate::doppel::logs::LogFormat;
use crate::doppel::understanding::scope_value_ok;
use crate::usage::time::{format_rfc3339_ms, parse_rfc3339_ms};

const HOUR_MS: u64 = 60 * 60 * 1000;
/// The longest window one fetch covers. Its `--offset` / `--timespan` (the
/// window in hours, rounded up, plus one) then stays within
/// [`MAX_AZURE_HOURS`].
pub const MAX_AZURE_WINDOW_MS: u64 = 24 * HOUR_MS;
pub const MAX_AZURE_HOURS: u64 = 25;
/// The rows each shape returns at most; a read that returns as many is
/// truncated.
pub const EXCEPTION_ROWS: usize = 20;
pub const REQUEST_ROWS: usize = 50;

/// Said when a Log Analytics target has no workspace id yet.
pub const NO_WORKSPACE_ID: &str = "its workspace id is not known yet";
/// Said when the workspace-id lookup found nothing it could keep.
pub const WORKSPACE_NOT_FOUND: &str = "I could not find the workspace id";

/// One of the two queries an Azure read runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AzureShape {
    /// Exceptions grouped by type and problem id, with one message each.
    Exceptions,
    /// Requests counted by result code.
    Requests,
}

impl AzureShape {
    pub const ALL: [Self; 2] = [Self::Exceptions, Self::Requests];

    /// The only KQL raum sends: `{from}` and `{to}` are `datetime(…Z)`
    /// literals of whole seconds made here, `role` a scope value that passed
    /// the charset (it cannot hold a quote).
    #[must_use]
    pub fn kql(
        self,
        provider: LogProvider,
        from_ms: u64,
        to_ms: u64,
        role: Option<&str>,
    ) -> String {
        let analytics = provider == LogProvider::LogAnalytics;
        let time = if analytics {
            "TimeGenerated"
        } else {
            "timestamp"
        };
        let table = match (self, analytics) {
            (Self::Exceptions, false) => "exceptions",
            (Self::Requests, false) => "requests",
            (Self::Exceptions, true) => "AppExceptions",
            (Self::Requests, true) => "AppRequests",
        };
        let mut q = format!(
            "{table} | where {time} between ({} .. {})",
            literal(from_ms),
            literal(to_ms)
        );
        if let Some(role) = role {
            let column = if analytics {
                "AppRoleName"
            } else {
                "cloud_RoleName"
            };
            let _ = write!(q, " | where {column} == \"{role}\"");
        }
        match self {
            Self::Exceptions => {
                let (kind, problem, message) = if analytics {
                    ("ExceptionType", "ProblemId", "OuterMessage")
                } else {
                    ("type", "problemId", "outerMessage")
                };
                let _ = write!(
                    q,
                    " | summarize n = count(), first = min({time}), last = max({time}), sample = \
                     take_any({message}) by {kind}, {problem} | top {EXCEPTION_ROWS} by n desc"
                );
            }
            Self::Requests => {
                let code = if analytics {
                    "ResultCode"
                } else {
                    "resultCode"
                };
                let _ = write!(
                    q,
                    " | summarize n = count() by {code} | top {REQUEST_ROWS} by n desc"
                );
            }
        }
        q
    }

    /// How the rows of this shape are reduced.
    #[must_use]
    pub fn format(self) -> LogFormat {
        match self {
            Self::Exceptions => LogFormat::AzureExceptions,
            Self::Requests => LogFormat::AzureRequests,
        }
    }
}

/// `datetime(2026-12-04T09:00:00Z)`, the second `ms` falls in.
fn literal(ms: u64) -> String {
    let whole = i64::try_from(ms / 1000 * 1000).unwrap_or(0);
    let text = format_rfc3339_ms(whole);
    format!("datetime({})", text.replace(".000Z", "Z"))
}

/// `00000000-0000-0000-0000-000000000000`, any case.
#[must_use]
pub fn is_guid(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// The scope a target of `provider` needs before it can be kept: an app
/// and its resource group; a workspace id, or a workspace name and its
/// resource group to look the id up.
pub(super) fn check_scope(
    provider: LogProvider,
    scope: &BTreeMap<String, String>,
) -> Result<(), String> {
    let has = |k: &str| scope.contains_key(k);
    match provider {
        LogProvider::AppInsights if !has("app") => Err("it names no app".to_string()),
        LogProvider::AppInsights if !has("resource_group") => {
            Err("it names no resource group".to_string())
        }
        LogProvider::LogAnalytics
            if !(scope.get("workspace_id").is_some_and(|w| is_guid(w))
                || (has("name") && has("resource_group"))) =>
        {
            Err("it names no workspace".to_string())
        }
        _ => Ok(()),
    }
}

/// The argv code builds for one shape over `from..to`.
fn build(
    provider: LogProvider,
    scope: &BTreeMap<String, String>,
    shape: AzureShape,
    from_ms: u64,
    to_ms: u64,
) -> Result<Vec<String>, String> {
    let get = |key: &str| scope.get(key).map(String::as_str);
    let hours = to_ms.saturating_sub(from_ms).div_ceil(HOUR_MS) + 1;
    let kql = shape.kql(provider, from_ms, to_ms, get("role"));
    let words: Vec<String> = match provider {
        LogProvider::AppInsights => {
            let app = get("app").ok_or("it names no app")?;
            let group = get("resource_group").ok_or("it names no resource group")?;
            [
                "az",
                "monitor",
                "app-insights",
                "query",
                "--app",
                app,
                "--resource-group",
                group,
                "--analytics-query",
                &kql,
                "--offset",
                &format!("{hours}h"),
                "--output",
                "json",
                "--only-show-errors",
            ]
            .map(String::from)
            .to_vec()
        }
        LogProvider::LogAnalytics => {
            let workspace = get("workspace_id")
                .filter(|w| is_guid(w))
                .ok_or(NO_WORKSPACE_ID)?;
            [
                "az",
                "monitor",
                "log-analytics",
                "query",
                "--workspace",
                workspace,
                "--analytics-query",
                &kql,
                "--timespan",
                &format!("PT{hours}H"),
                "--output",
                "json",
                "--only-show-errors",
            ]
            .map(String::from)
            .to_vec()
        }
        LogProvider::Kubernetes | LogProvider::Fly => {
            return Err("not an Azure target".to_string());
        }
    };
    Ok(words)
}

/// The two fetches of `since..until`: exceptions, then requests. `Err`
/// for an incomplete scope, or a window that is empty or longer than
/// [`MAX_AZURE_WINDOW_MS`].
pub(super) fn fetches(
    provider: LogProvider,
    scope: &BTreeMap<String, String>,
    since_ms: u64,
    until_ms: u64,
) -> Result<Vec<Fetch>, String> {
    window_ok(since_ms, until_ms)?;
    AzureShape::ALL
        .into_iter()
        .map(|shape| {
            Ok(Fetch {
                argv: build(provider, scope, shape, since_ms, until_ms)?,
                format: shape.format(),
            })
        })
        .collect()
}

fn window_ok(from_ms: u64, to_ms: u64) -> Result<(), String> {
    if to_ms <= from_ms {
        return Err("the window is empty".to_string());
    }
    if to_ms - from_ms > MAX_AZURE_WINDOW_MS {
        return Err("the window is longer than 24 hours".to_string());
    }
    Ok(())
}

/// The window a query names: the two `datetime(…)` literals of its time
/// filter.
fn window_of(kql: &str) -> Option<(u64, u64)> {
    let (_, rest) = kql.split_once(" between (datetime(")?;
    let (from, rest) = rest.split_once(") .. datetime(")?;
    let (to, _) = rest.split_once("))")?;
    let ms = |t: &str| parse_rfc3339_ms(t).and_then(|v| u64::try_from(v).ok());
    Some((ms(from)?, ms(to)?))
}

/// The runner's last check before an Azure fetch: the argv is byte-equal
/// to what code builds from the target's scope for one of the shapes over
/// the window its query names, and that window is at most 24 hours. So:
/// program `az`, the words `monitor app-insights query` or
/// `monitor log-analytics query`, each flag once and no other, the scope's
/// values, and a query raum wrote.
pub(super) fn check_fetch(
    provider: LogProvider,
    scope: &BTreeMap<String, String>,
    argv: &[String],
) -> Result<(), String> {
    if argv.first().map(String::as_str) != Some("az") {
        return Err("an Azure target runs only `az`".to_string());
    }
    let query = argv
        .iter()
        .position(|a| a == "--analytics-query")
        .and_then(|at| argv.get(at + 1))
        .ok_or("the command holds no query")?;
    let (from, to) = window_of(query).ok_or("the query is not one raum builds")?;
    window_ok(from, to)?;
    let built = AzureShape::ALL
        .into_iter()
        .any(|shape| build(provider, scope, shape, from, to).is_ok_and(|b| b == argv));
    if built {
        Ok(())
    } else {
        Err("the command is not one raum builds".to_string())
    }
}

/// The lookup of a Log Analytics workspace's id, from its name and
/// resource group: run once before the first fetch, through the raw
/// runner (the probe redaction would blank the id). `None` without both.
#[must_use]
pub fn workspace_lookup(scope: &BTreeMap<String, String>) -> Option<Vec<String>> {
    let name = scope.get("name").filter(|v| scope_value_ok(v))?;
    let group = scope.get("resource_group").filter(|v| scope_value_ok(v))?;
    Some(
        [
            "az",
            "monitor",
            "log-analytics",
            "workspace",
            "show",
            "--name",
            name,
            "--resource-group",
            group,
            "--query",
            "customerId",
            "-o",
            "tsv",
        ]
        .map(String::from)
        .to_vec(),
    )
}

/// The runner's check before the lookup: exactly what code builds.
pub fn check_lookup(scope: &BTreeMap<String, String>, argv: &[String]) -> Result<(), String> {
    if workspace_lookup(scope).is_some_and(|built| built == argv) {
        Ok(())
    } else {
        Err("the lookup is not one raum builds".to_string())
    }
}

/// The workspace id in a lookup's output: kept only when the output is
/// exactly one GUID.
#[must_use]
pub fn workspace_id_of(output: &str) -> Option<String> {
    let mut lines = output.lines().map(str::trim).filter(|l| !l.is_empty());
    let id = lines.next()?;
    (lines.next().is_none() && is_guid(id)).then(|| id.to_ascii_lowercase())
}

/// Why an `az` read failed, in words for the developer, from what the
/// runner returned: its exit code (none when stopped) and its output with
/// stderr. Never quotes the output.
#[must_use]
pub fn failure_reason(argv: &[String], exit: Option<i32>, text: &str) -> String {
    let program = argv.first().map_or("the command", String::as_str);
    let lower = text.to_ascii_lowercase();
    if lower.contains("is not installed") && lower.contains(&format!("`{program}`")) {
        return format!("{program} is not installed");
    }
    if program != "az" {
        return match exit {
            Some(code) => format!("it ended with code {code}"),
            None => "it did not finish in time".to_string(),
        };
    }
    if lower.contains("az login") {
        return "you are not logged in to az".to_string();
    }
    // With dynamic installs off, az names the group it does not know; the
    // extension is the one that brings the command.
    if lower.contains("requires the extension")
        || (lower.contains("not recognized") && lower.contains("extension"))
    {
        let words: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
        let name = if words.starts_with(&["monitor", "app-insights"]) {
            "application-insights"
        } else {
            "log-analytics"
        };
        return format!(
            "it needs the az extension {name}; `az extension add -n {name}` installs it"
        );
    }
    if lower.contains("notfound")
        || lower.contains("not found")
        || lower.contains("could not be found")
        || lower.contains("does not exist")
    {
        return "not found in your current az subscription".to_string();
    }
    match exit {
        Some(code) => format!("it ended with code {code}"),
        None => "it did not finish in time".to_string(),
    }
}

/// A chat turn's Azure log query, as far as a target can be built from it:
/// only where it reads (`--app` and `--resource-group`, or `--workspace`),
/// never its query or any other flag. `None` when it is not an
/// `az monitor app-insights query|events` or `az monitor log-analytics
/// query` command, or a value fails the charset.
pub(super) fn read_az(args: &[String]) -> Result<LogRead, String> {
    let mut words: Vec<&str> = Vec::new();
    let mut scope: BTreeMap<String, String> = BTreeMap::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        i += 1;
        if !arg.starts_with('-') {
            words.push(arg);
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) => (f, Some(v)),
            None => (arg, None),
        };
        let value = match inline {
            Some(v) => Some(v),
            None if args.get(i).is_some_and(|n| !n.starts_with('-')) => {
                i += 1;
                Some(args[i - 1].as_str())
            }
            None => None,
        };
        let key = match flag {
            "--app" | "-a" | "--apps" => "app",
            "--resource-group" | "-g" => "resource_group",
            "--workspace" | "-w" => "workspace_id",
            _ => continue,
        };
        if let Some(v) = value
            && scope.insert(key.to_string(), v.to_string()).is_some()
        {
            return Err(format!("it names its {} twice", key.replace('_', " ")));
        }
    }
    let provider = match words.as_slice() {
        ["monitor", "app-insights", "query" | "events", ..] => LogProvider::AppInsights,
        ["monitor", "log-analytics", "query", ..] => LogProvider::LogAnalytics,
        _ => return Err("counting errors from that `az` command is not supported".to_string()),
    };
    let keep: &[&str] = match provider {
        LogProvider::AppInsights => &["app", "resource_group"],
        _ => &["workspace_id"],
    };
    scope.retain(|k, _| keep.contains(&k.as_str()));
    if let Some((key, _)) = scope.iter().find(|(_, v)| !scope_value_ok(v)) {
        return Err(format!(
            "its {} is not a value raum puts into a command",
            key.replace('_', " ")
        ));
    }
    if provider == LogProvider::LogAnalytics
        && !scope.get("workspace_id").is_some_and(|w| is_guid(w))
    {
        return Err("it names no workspace id".to_string());
    }
    check_scope(provider, &scope)?;
    Ok(LogRead {
        provider,
        scope,
        ..LogRead::default()
    })
}

#[cfg(test)]
mod tests;
