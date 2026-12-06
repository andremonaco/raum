//! Azure query rows (plan 60 §3.9), reduced like log lines: counts and
//! signatures, with only checked text on them. The rows come from the two
//! fixed shapes (`knowledge::AzureShape`), already counted by Azure:
//! exceptions grouped by type and problem id with one message each, and
//! requests counted by result code.
//!
//! A signature's id is the hash of the normalised `type|problemId`, its
//! class the last dotted part of the type under the same rule as a line's
//! (known, or named in the project's source), its place a `path:line` of
//! the problem id the repository has. The message goes into the samples
//! only, cleaned up as a line is; no other field ever holds its text.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use serde_json::{Map, Value};

use super::{
    Acc, ID_CHARS, LogDigest, LogFormat, MAX_SAMPLES, class_shape, clip_chars, finish,
    location_candidates, normalise,
};
use crate::doppel::knowledge::{EXCEPTION_ROWS, REQUEST_ROWS};
use crate::usage::time::parse_rfc3339_ms;

type Row = Map<String, Value>;

/// The rows of `az … query --output json`: App Insights answers with its
/// `tables` (columns and rows), Log Analytics with one object per row.
fn rows_of(json: &str) -> Result<Vec<Row>, String> {
    const NOT_A_TABLE: &str = "az did not answer with a table";
    let value: Value = serde_json::from_str(json.trim()).map_err(|_| NOT_A_TABLE.to_string())?;
    match value {
        Value::Array(items) => items
            .into_iter()
            .map(|item| match item {
                Value::Object(row) => Ok(row),
                _ => Err(NOT_A_TABLE.to_string()),
            })
            .collect(),
        Value::Object(mut answer) => {
            let Some(Value::Array(mut tables)) = answer.remove("tables") else {
                return Err(NOT_A_TABLE.to_string());
            };
            if tables.is_empty() {
                return Ok(Vec::new());
            }
            let table = tables.swap_remove(0);
            let columns: Vec<String> = table
                .get("columns")
                .and_then(Value::as_array)
                .ok_or(NOT_A_TABLE)?
                .iter()
                .map(|c| {
                    c.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string()
                })
                .collect();
            let rows = table
                .get("rows")
                .and_then(Value::as_array)
                .ok_or(NOT_A_TABLE)?;
            Ok(rows
                .iter()
                .filter_map(Value::as_array)
                .map(|cells| columns.iter().cloned().zip(cells.iter().cloned()).collect())
                .collect())
        }
        _ => Err(NOT_A_TABLE.to_string()),
    }
}

/// The first of `keys` the row has as text.
fn text<'a>(row: &'a Row, keys: &[&str]) -> &'a str {
    keys.iter()
        .find_map(|k| row.get(*k).and_then(Value::as_str))
        .unwrap_or_default()
}

/// A count, written as a number or (Log Analytics) as text.
fn number(row: &Row, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| match row.get(*k)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    })
}

fn time(row: &Row, key: &str) -> Option<u64> {
    row.get(key)
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_ms)
        .and_then(|ms| u64::try_from(ms).ok())
}

fn count(row: &Row) -> u32 {
    number(row, &["n"]).map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
}

/// Reduce the rows of one Azure read of `since_ms..until_ms` (`format` is
/// [`LogFormat::AzureExceptions`] or [`LogFormat::AzureRequests`]).
/// Exceptions: each row one signature, `error_lines` their sum. Requests:
/// `lines_read` their sum, each 5xx code a signature `HTTP {code}` (its
/// requests counted as errors), 4xx as `client_errors`. `truncated` when a
/// shape returned as many rows as it asks for at most. `class_known` and
/// `in_repo` as for [`super::reduce`]. `Err` when the output is not a table:
/// such a read covers nothing.
pub fn reduce_rows(
    format: LogFormat,
    json: &str,
    since_ms: u64,
    until_ms: u64,
    class_known: impl Fn(&str) -> bool,
    in_repo: impl Fn(&str, usize) -> Option<String>,
) -> Result<LogDigest, String> {
    let cap = match format {
        LogFormat::AzureExceptions => EXCEPTION_ROWS,
        LogFormat::AzureRequests => REQUEST_ROWS,
        _ => return Err("not an Azure read".to_string()),
    };
    let rows = rows_of(json)?;
    let mut d = LogDigest {
        format,
        requested_since_ms: since_ms,
        until_ms,
        truncated: rows.len() >= cap,
        ..LogDigest::default()
    };
    let mut sigs: HashMap<String, Acc<'_>> = HashMap::new();
    for row in &rows {
        let n = count(row);
        if n == 0 {
            continue;
        }
        if format == LogFormat::AzureRequests {
            d.lines_read = d.lines_read.saturating_add(n);
            let Some(code) =
                number(row, &["resultCode", "ResultCode"]).and_then(|c| u16::try_from(c).ok())
            else {
                continue;
            };
            if (500..=599).contains(&code) {
                d.error_lines = d.error_lines.saturating_add(n);
                let order = sigs.len();
                let acc = sigs.entry(format!("http {code}")).or_insert(Acc {
                    order,
                    count: 0,
                    first_ms: None,
                    last_ms: None,
                    status: Some(code),
                    class: None,
                    locations: Vec::new(),
                    samples: Vec::new(),
                });
                acc.count = acc.count.saturating_add(n);
            } else if (400..=499).contains(&code) {
                d.client_errors = d.client_errors.saturating_add(n);
            }
            continue;
        }
        d.error_lines = d.error_lines.saturating_add(n);
        let kind = text(row, &["type", "ExceptionType"]);
        let problem = text(row, &["problemId", "ProblemId"]);
        let message = text(row, &["sample"]);
        let (first, last) = (time(row, "first"), time(row, "last"));
        for at in [first, last].into_iter().flatten() {
            d.oldest_ms = Some(d.oldest_ms.map_or(at, |o| o.min(at)));
            d.newest_ms = Some(d.newest_ms.map_or(at, |o| o.max(at)));
        }
        let mut key = normalise(&format!("{kind}|{problem}"));
        key.truncate(clip_chars(&key, ID_CHARS).len());
        let order = sigs.len();
        match sigs.entry(key) {
            Entry::Occupied(mut held) => {
                let acc = held.get_mut();
                acc.count = acc.count.saturating_add(n);
                acc.first_ms = match (acc.first_ms, first) {
                    (Some(had), Some(now)) => Some(had.min(now)),
                    (had, now) => had.or(now),
                };
                acc.last_ms = acc.last_ms.max(last);
                if !message.is_empty() && acc.samples.len() < MAX_SAMPLES {
                    acc.samples.push(message);
                }
            }
            Entry::Vacant(slot) => {
                slot.insert(Acc {
                    order,
                    count: n,
                    first_ms: first,
                    last_ms: last,
                    status: None,
                    class: kind
                        .rsplit('.')
                        .next()
                        .filter(|c| class_shape(c.as_bytes()))
                        .map(str::to_string),
                    locations: location_candidates(problem),
                    samples: if message.is_empty() {
                        Vec::new()
                    } else {
                        vec![message]
                    },
                });
            }
        }
    }
    d.signatures = finish(sigs, &class_known, &in_repo);
    Ok(d)
}

#[cfg(test)]
mod tests;
