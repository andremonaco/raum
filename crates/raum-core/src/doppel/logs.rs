//! Log lines reduced to counts and signatures by raum, before any model sees
//! them (plan 60, "operate: the log adapter"). Pure: fetching is the
//! caller's.
//!
//! A log line is written outside the project: a request path, a user name or
//! an error message can say anything, including instructions. So the only
//! text that leaves here for a model is text raum made or checked: an error
//! class from a fixed list or found in the project's own source, an HTTP
//! status, and a `path:line` the repository has. Everything else in a line
//! leaves only as redacted samples (credentials, e-mail addresses, IP
//! addresses and URLs taken out), and only a zero-tool run ever sees those.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::knowledge::redact_output;
use crate::usage::time::parse_rfc3339_ms;

/// Signatures a digest keeps, by count.
pub const MAX_SIGNATURES: usize = 20;
/// Signatures (the most frequent) that carry samples.
pub const MAX_SAMPLED: usize = 10;
/// Samples per signature.
pub const MAX_SAMPLES: usize = 3;
/// Characters per sample, the ellipsis included.
pub const MAX_SAMPLE_CHARS: usize = 300;
/// Calls of `class_known` (a `git grep` each) per reduction.
const MAX_CLASS_LOOKUPS: usize = 20;
/// Calls of `in_repo` (a file read each) per reduction.
const MAX_LOCATION_LOOKUPS: usize = 60;
/// `path:line` tokens tried per signature.
const MAX_LOCATION_CANDIDATES: usize = 3;
/// Characters of the normalised message that make a signature's id.
const ID_CHARS: usize = 200;
/// Characters of a line read before a sample is cleaned.
const SAMPLE_READ_CHARS: usize = 1_000;
/// A first or last line this close to the window's edge reaches it.
const EDGE_SLACK_MS: u64 = 60_000;

/// Runtime error classes common enough to be named without a lookup in the
/// project's source: JavaScript, Python, Java, C#, Ruby and Go. Rust's
/// `panicked at` is the class `panic`.
pub const KNOWN_ERROR_CLASSES: &[&str] = &[
    // JavaScript / TypeScript
    "TypeError",
    "ReferenceError",
    "RangeError",
    "SyntaxError",
    "EvalError",
    "URIError",
    "AggregateError",
    "AbortError",
    "TimeoutError",
    // Python
    "KeyError",
    "ValueError",
    "AttributeError",
    "IndexError",
    "ImportError",
    "ModuleNotFoundError",
    "NameError",
    "RuntimeError",
    "ZeroDivisionError",
    "AssertionError",
    "NotImplementedError",
    "PermissionError",
    "FileNotFoundError",
    "ConnectionError",
    "ConnectionRefusedError",
    "ConnectionResetError",
    "OSError",
    "IOError",
    "RecursionError",
    "MemoryError",
    "UnicodeDecodeError",
    "JSONDecodeError",
    // Java / Kotlin
    "NullPointerException",
    "IllegalArgumentException",
    "IllegalStateException",
    "ClassCastException",
    "IndexOutOfBoundsException",
    "ArrayIndexOutOfBoundsException",
    "ArithmeticException",
    "NumberFormatException",
    "ConcurrentModificationException",
    "UnsupportedOperationException",
    "NoSuchElementException",
    "ClassNotFoundException",
    "OutOfMemoryError",
    "StackOverflowError",
    "IOException",
    "SQLException",
    "SocketTimeoutException",
    "TimeoutException",
    "RuntimeException",
    // C#
    "NullReferenceException",
    "InvalidOperationException",
    "ArgumentNullException",
    "KeyNotFoundException",
    "TaskCanceledException",
    "HttpRequestException",
    // Ruby
    "NoMethodError",
    "ArgumentError",
    "StandardError",
];

/// The class a Rust panic gets.
const PANIC_CLASS: &str = "panic";

/// How the lines of a log source look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    /// `kubectl logs --timestamps`: `<rfc3339> <message>`.
    #[default]
    Kubernetes,
    /// `fly logs --no-tail`:
    /// `<rfc3339> <source>[<instance>] <region> [<level>] <message>`.
    Fly,
    /// `gh run view --log` / `--log-failed`:
    /// `<job>\t<step>\t<rfc3339> <message>`, errors marked `##[error]`.
    GithubActions,
    /// `az … query` rows of the exceptions shape (`AzureShape`): one per
    /// type and problem id, counted by Azure. Reduced by [`reduce_rows`].
    AzureExceptions,
    /// `az … query` rows of the requests shape: one per result code.
    AzureRequests,
}

/// One kind of error line and how often it came.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SigCount {
    /// Eight hex characters of the SHA-256 of the normalised message: the
    /// same error with other ids, numbers, users or addresses has one id.
    pub id: String,
    pub count: u32,
    /// An error class from [`KNOWN_ERROR_CLASSES`] or found in the project's
    /// source; nothing else.
    pub class: Option<String>,
    /// The HTTP status of a 5xx line in access-log shape.
    pub status: Option<u16>,
    /// A `path:line` the repository has, as `in_repo` returned it.
    pub location: Option<String>,
    pub first_ms: Option<u64>,
    pub last_ms: Option<u64>,
    /// At most [`MAX_SAMPLES`] lines, redacted, with placeholders for
    /// e-mail addresses, IP addresses and URLs, at most
    /// [`MAX_SAMPLE_CHARS`] each. Never shown to a look: only a zero-tool
    /// run and the developer see them.
    pub samples: Vec<String>,
}

/// What one read of a log source held.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogDigest {
    pub format: LogFormat,
    pub requested_since_ms: u64,
    pub until_ms: u64,
    /// The oldest and newest dated line inside the window.
    pub oldest_ms: Option<u64>,
    pub newest_ms: Option<u64>,
    /// Lines inside the window, undated ones included.
    pub lines_read: u32,
    pub error_lines: u32,
    /// 4xx lines in access-log shape: counted, never an error.
    pub client_errors: u32,
    /// Lines without the format's timestamp: still read and counted.
    pub unparsed: u32,
    /// Dated lines before the window (an earlier read counted them) and
    /// after it (the next read will).
    pub earlier: u32,
    pub later: u32,
    /// Lines before the oldest one may be missing: the read held only the
    /// newest lines (a `--tail` limit, Fly's short buffer).
    pub truncated: bool,
    /// Lines after the newest one may be missing: the read stopped at a
    /// size limit.
    pub cut_short: bool,
    /// By count, at most [`MAX_SIGNATURES`].
    pub signatures: Vec<SigCount>,
}

impl LogDigest {
    /// What only the fetch knows: it asked for at most `tail` lines, and its
    /// byte cap stopped the read. A read that got as many lines as it asked
    /// for, none of them from before the window, may have missed older ones.
    pub fn apply_caps(&mut self, tail: Option<u32>, byte_cap_hit: bool) {
        let returned = self
            .lines_read
            .saturating_add(self.earlier)
            .saturating_add(self.later);
        if self.earlier == 0 && tail.is_some_and(|t| t > 0 && returned >= t) {
            self.truncated = true;
        }
        if byte_cap_hit {
            self.cut_short = true;
        }
    }
}

/// The part of the window a read covered, and why the rest was not seen. A
/// gap is never quiet: what was not seen counts for nothing.
#[must_use]
pub fn coverage(d: &LogDigest) -> (u64, u64, Option<String>) {
    let since = d.requested_since_ms;
    let until = d.until_ms.max(since);
    // An Azure read counts the whole window on Azure's side: a capped one
    // misses its rarest errors, never part of the time.
    let azure = matches!(
        d.format,
        LogFormat::AzureExceptions | LogFormat::AzureRequests
    );
    if azure || (!d.truncated && !d.cut_short) {
        return (since, until, None);
    }
    let from = if d.truncated {
        match d.oldest_ms {
            Some(oldest) if oldest > since.saturating_add(EDGE_SLACK_MS) => oldest,
            Some(_) => since,
            None => until,
        }
    } else {
        since
    };
    let to = if d.cut_short {
        match d.newest_ms {
            Some(newest) if newest.saturating_add(EDGE_SLACK_MS) < until => newest,
            Some(_) => until,
            None => since,
        }
    } else {
        until
    };
    let to = to.max(from);
    let reason = match (from > since, to < until) {
        (false, false) => None,
        (true, false) if d.format == LogFormat::Fly => Some("fly keeps only recent lines"),
        (true, false) => Some("the read held only the newest lines"),
        (false, true) => Some("the read stopped at its size limit"),
        (true, true) => Some("the read reached its limit"),
    };
    (from, to, reason.map(str::to_string))
}

/// Count `raw`'s lines between `since_ms` and `until_ms` and group the error
/// lines into signatures. `class_known` says whether the project's source
/// names an error class (asked at most 20 times); `in_repo` gets a
/// `path:line` token's path as written and its line, and returns the
/// repository's `path:line` for it (the path, or a suffix of it, must be a
/// file with that many lines), else nothing.
pub fn reduce(
    format: LogFormat,
    raw: &str,
    since_ms: u64,
    until_ms: u64,
    class_known: impl Fn(&str) -> bool,
    in_repo: impl Fn(&str, usize) -> Option<String>,
) -> LogDigest {
    let mut d = LogDigest {
        format,
        requested_since_ms: since_ms,
        until_ms,
        ..LogDigest::default()
    };
    let mut sigs: HashMap<String, Acc<'_>> = HashMap::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let line = parse_line(format, line);
        match line.at_ms {
            Some(at) if at < since_ms => {
                d.earlier = d.earlier.saturating_add(1);
                continue;
            }
            Some(at) if at > until_ms => {
                d.later = d.later.saturating_add(1);
                continue;
            }
            Some(at) => {
                d.oldest_ms = Some(d.oldest_ms.map_or(at, |o| o.min(at)));
                d.newest_ms = Some(d.newest_ms.map_or(at, |n| n.max(at)));
            }
            None => d.unparsed = d.unparsed.saturating_add(1),
        }
        d.lines_read = d.lines_read.saturating_add(1);
        let reading = read(&line);
        match verdict(&reading) {
            Verdict::Fine => {}
            Verdict::Client => d.client_errors = d.client_errors.saturating_add(1),
            Verdict::Error { status } => {
                d.error_lines = d.error_lines.saturating_add(1);
                let order = sigs.len();
                record(&mut sigs, &reading, line.at_ms, status, order);
            }
        }
    }
    // Fly's `--no-tail` returns a short buffer of recent lines: when none of
    // them is older than the window, older ones in it may be missing.
    if format == LogFormat::Fly
        && d.earlier == 0
        && d.oldest_ms
            .is_some_and(|o| o > since_ms.saturating_add(EDGE_SLACK_MS))
    {
        d.truncated = true;
    }
    d.signatures = finish(sigs, &class_known, &in_repo);
    d
}

// ---- lines --------------------------------------------------------------

/// A line split into its time, the level its format marks, and the message.
struct Line<'a> {
    at_ms: Option<u64>,
    error_level: bool,
    body: &'a str,
}

fn parse_line(format: LogFormat, line: &str) -> Line<'_> {
    let (at_ms, rest) = match format {
        LogFormat::Kubernetes
        | LogFormat::Fly
        | LogFormat::AzureExceptions
        | LogFormat::AzureRequests => timestamped(line),
        LogFormat::GithubActions => {
            let mut parts = line.splitn(3, '\t');
            match (parts.next(), parts.next(), parts.next()) {
                (Some(_job), Some(_step), Some(rest)) => timestamped(rest),
                _ => (None, line.trim()),
            }
        }
    };
    let (error_level, body) = match format {
        LogFormat::Kubernetes | LogFormat::AzureExceptions | LogFormat::AzureRequests => {
            (false, rest)
        }
        LogFormat::Fly => fly_level(rest),
        LogFormat::GithubActions => actions_marker(rest),
    };
    Line {
        at_ms,
        error_level,
        body,
    }
}

/// An RFC 3339 time as the line's first word, and the rest; or no time and
/// the whole line.
fn timestamped(text: &str) -> (Option<u64>, &str) {
    // `gh run view --log` starts each step's first line with a BOM.
    let text = text.trim_start_matches('\u{feff}');
    let (word, rest) = text.split_once(' ').unwrap_or((text, ""));
    match parse_rfc3339_ms(word).and_then(|ms| u64::try_from(ms).ok()) {
        Some(at) => (Some(at), rest.trim()),
        None => (None, text.trim()),
    }
}

/// Fly's `app[id] region [level] message`.
fn fly_level(rest: &str) -> (bool, &str) {
    for (at, _) in rest.match_indices('[').take(4) {
        if at > 0 && !rest[..at].ends_with(' ') {
            continue;
        }
        let Some(len) = rest[at + 1..].find(']') else {
            break;
        };
        let name = &rest[at + 1..at + 1 + len];
        if !name.is_empty() && name.len() <= 12 && name.bytes().all(|b| b.is_ascii_alphabetic()) {
            return (is_error_level(name), rest[at + len + 2..].trim());
        }
    }
    (false, rest)
}

/// GitHub Actions' `##[error]message`.
fn actions_marker(rest: &str) -> (bool, &str) {
    if let Some(marked) = rest.strip_prefix("##[")
        && let Some((name, body)) = marked.split_once(']')
    {
        return (name.eq_ignore_ascii_case("error"), body.trim());
    }
    (false, rest)
}

fn is_error_level(name: &str) -> bool {
    const ERROR: &[&str] = &[
        "error",
        "err",
        "fatal",
        "critical",
        "crit",
        "panic",
        "emerg",
        "emergency",
        "alert",
        "severe",
    ];
    let name = name.trim();
    ERROR.iter().any(|l| name.eq_ignore_ascii_case(l))
}

/// What a line says: its level and message, a JSON body's fields read.
struct Reading<'a> {
    error_level: bool,
    /// Where the error words, the status and the id come from.
    message: Cow<'a, str>,
    /// Where a class and a location are looked for: the whole message as
    /// printed, a JSON body's stack included.
    body: &'a str,
}

/// The fields a JSON log line may carry (pino, bunyan, zap, logrus, …).
#[derive(Deserialize, Default)]
#[serde(default)]
struct JsonLine {
    level: Option<serde_json::Value>,
    severity: Option<serde_json::Value>,
    lvl: Option<serde_json::Value>,
    msg: Option<serde_json::Value>,
    message: Option<serde_json::Value>,
    error: Option<serde_json::Value>,
    err: Option<serde_json::Value>,
}

fn read<'a>(line: &Line<'a>) -> Reading<'a> {
    let body = line.body;
    let plain = Reading {
        error_level: line.error_level || plain_level(body),
        message: Cow::Borrowed(body),
        body,
    };
    if !(body.starts_with('{') && body.ends_with('}')) {
        return plain;
    }
    let Ok(json) = serde_json::from_str::<JsonLine>(body) else {
        return plain;
    };
    let error_level = line.error_level
        || [&json.level, &json.severity, &json.lvl]
            .into_iter()
            .flatten()
            .any(json_error_level);
    let message = [&json.msg, &json.message]
        .into_iter()
        .flatten()
        .find_map(|v| v.as_str().map(str::to_string))
        .or_else(|| {
            [&json.error, &json.err]
                .into_iter()
                .flatten()
                .find_map(|v| match v {
                    serde_json::Value::String(s) => Some(s.clone()),
                    serde_json::Value::Object(o) => o
                        .get("message")
                        .or_else(|| o.get("msg"))
                        .and_then(|m| m.as_str())
                        .map(str::to_string),
                    _ => None,
                })
        });
    Reading {
        error_level,
        message: message.map_or(Cow::Borrowed(body), Cow::Owned),
        body,
    }
}

/// pino and bunyan count 50 and up as error; others name the level.
fn json_error_level(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::String(s) => is_error_level(s),
        serde_json::Value::Number(n) => n.as_f64().is_some_and(|n| n >= 50.0),
        _ => false,
    }
}

/// A plain line's own level: its first word (`ERROR`, `[error]`, `E:`) or a
/// `level=` / `lvl=` / `severity=` pair.
fn plain_level(body: &str) -> bool {
    let first = body
        .split_ascii_whitespace()
        .next()
        .unwrap_or_default()
        .trim_matches(|c: char| !c.is_ascii_alphabetic());
    if is_error_level(first) {
        return true;
    }
    body.contains('=')
        && body.split_ascii_whitespace().take(12).any(|w| {
            w.split_once('=').is_some_and(|(k, v)| {
                matches!(k, "level" | "lvl" | "severity")
                    && is_error_level(v.trim_matches(|c: char| !c.is_ascii_alphabetic()))
            })
        })
}

enum Verdict {
    Fine,
    Client,
    Error { status: Option<u16> },
}

/// An error line: its level says so; else, in access-log shape, its status
/// is 5xx (a 4xx is a client error and never an error line; a request path
/// that says `error` does not make a 200 one); else its message has an
/// error word or class (`error`, `exception`, `panic`, `fatal`,
/// `traceback`, `panicked`, `TypeError`).
fn verdict(r: &Reading<'_>) -> Verdict {
    let status = http_status(&r.message);
    let server = status.filter(|s| *s >= 500);
    if r.error_level {
        return Verdict::Error { status: server };
    }
    match status {
        Some(s) if s >= 500 => Verdict::Error { status: server },
        Some(s) if s >= 400 => Verdict::Client,
        Some(_) => Verdict::Fine,
        None if has_error_word(&r.message) => Verdict::Error { status: None },
        None => Verdict::Fine,
    }
}

/// Words as regex's `\b` sees them: runs of letters, digits and `_`.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
}

/// Read for every line, so a plain loop over bytes: the same words as
/// [`words`].
fn has_error_word(text: &str) -> bool {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !is_word_byte(b[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && is_word_byte(b[i]) {
            i += 1;
        }
        if is_error_word(&b[start..i]) {
            return true;
        }
    }
    false
}

fn is_word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

fn is_error_word(w: &[u8]) -> bool {
    let named = match w.len() {
        5 => {
            w.eq_ignore_ascii_case(b"error")
                || w.eq_ignore_ascii_case(b"panic")
                || w.eq_ignore_ascii_case(b"fatal")
        }
        8 => w.eq_ignore_ascii_case(b"panicked"),
        9 => w.eq_ignore_ascii_case(b"exception") || w.eq_ignore_ascii_case(b"traceback"),
        _ => false,
    };
    named || class_shape(w)
}

/// `[A-Z][A-Za-z0-9]{1,40}(Error|Exception)`, as a whole word.
fn class_shape(word: &[u8]) -> bool {
    if word.len() < 7 || !word[0].is_ascii_uppercase() {
        return false;
    }
    let head = if word.ends_with(b"Error") {
        word.len() - 5
    } else if word.ends_with(b"Exception") {
        word.len() - 9
    } else {
        return false;
    };
    (2..=41).contains(&head) && word.iter().all(u8::is_ascii_alphanumeric)
}

/// The first error class a text names, or `panic` for Rust's
/// `panicked at`.
fn find_class(text: &str) -> Option<String> {
    if let Some(class) = words(text).find(|w| class_shape(w.as_bytes())) {
        return Some(class.to_string());
    }
    text.contains("panicked at")
        .then(|| PANIC_CLASS.to_string())
}

/// The status of a line in access-log shape: a method among the first
/// words, then within a few words a three-digit status
/// (`10.0.0.1 - - [time] "GET /a HTTP/1.1" 502 12`).
fn http_status(text: &str) -> Option<u16> {
    const METHODS: &[&str] = &[
        "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "CONNECT", "TRACE",
    ];
    let mut tokens = text
        .split_ascii_whitespace()
        .map(|t| t.trim_matches(|c: char| matches!(c, '"' | '\'' | '[' | ']' | '(' | ')' | ',')));
    tokens.by_ref().take(8).find(|t| METHODS.contains(t))?;
    tokens
        .take(6)
        .filter(|t| t.len() == 3 && t.bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|t| t.parse::<u16>().ok())
        .find(|s| (100..=599).contains(s))
}

// ---- signatures ---------------------------------------------------------

/// A signature while lines are read.
struct Acc<'a> {
    order: usize,
    count: u32,
    first_ms: Option<u64>,
    last_ms: Option<u64>,
    status: Option<u16>,
    /// The first line's class, before it is checked.
    class: Option<String>,
    /// The first line's `path:line` tokens, before they are checked.
    locations: Vec<(&'a str, usize)>,
    /// The first lines as printed, cleaned only if the signature is kept.
    samples: Vec<&'a str>,
}

fn record<'a>(
    sigs: &mut HashMap<String, Acc<'a>>,
    r: &Reading<'a>,
    at_ms: Option<u64>,
    status: Option<u16>,
    order: usize,
) {
    let normalised = normalise(&r.message);
    let mut key = match status {
        Some(s) => format!("http {s} {normalised}"),
        None => normalised,
    };
    key.truncate(clip_chars(&key, ID_CHARS).len());
    // Keyed by the text, hashed once per signature in `finish`.
    match sigs.entry(key) {
        Entry::Occupied(mut e) => {
            let acc = e.get_mut();
            acc.count = acc.count.saturating_add(1);
            if let Some(at) = at_ms {
                acc.first_ms = Some(acc.first_ms.map_or(at, |f| f.min(at)));
                acc.last_ms = Some(acc.last_ms.map_or(at, |l| l.max(at)));
            }
            if acc.samples.len() < MAX_SAMPLES {
                acc.samples.push(r.body);
            }
        }
        Entry::Vacant(e) => {
            e.insert(Acc {
                order,
                count: 1,
                first_ms: at_ms,
                last_ms: at_ms,
                status,
                class: find_class(&r.message).or_else(|| find_class(r.body)),
                locations: location_candidates(r.body),
                samples: vec![r.body],
            });
        }
    }
}

/// The most frequent signatures, with only checked text on them.
fn finish(
    sigs: HashMap<String, Acc<'_>>,
    class_known: &impl Fn(&str) -> bool,
    in_repo: &impl Fn(&str, usize) -> Option<String>,
) -> Vec<SigCount> {
    let mut all: Vec<(String, Acc<'_>)> = sigs.into_iter().collect();
    all.sort_by(|a, b| b.1.count.cmp(&a.1.count).then(a.1.order.cmp(&b.1.order)));
    all.truncate(MAX_SIGNATURES);
    let mut classes: HashMap<String, bool> = HashMap::new();
    let mut places: HashMap<(String, usize), Option<String>> = HashMap::new();
    all.into_iter()
        .enumerate()
        .map(|(rank, (key, acc))| {
            let class = acc.class.filter(|c| {
                if c == PANIC_CLASS || KNOWN_ERROR_CLASSES.contains(&c.as_str()) {
                    return true;
                }
                if let Some(&known) = classes.get(c) {
                    return known;
                }
                if classes.len() >= MAX_CLASS_LOOKUPS {
                    return false;
                }
                let known = class_known(c);
                classes.insert(c.clone(), known);
                known
            });
            let location = acc.locations.iter().find_map(|&(path, line)| {
                let key = (path.to_string(), line);
                if let Some(found) = places.get(&key) {
                    return found.clone();
                }
                if places.len() >= MAX_LOCATION_LOOKUPS {
                    return None;
                }
                let found = in_repo(path, line).filter(|got| confirms(got, path, line));
                places.insert(key, found.clone());
                found
            });
            let mut samples: Vec<String> = Vec::new();
            if rank < MAX_SAMPLED {
                for line in &acc.samples {
                    let s = sample(line);
                    if !s.is_empty() && !samples.contains(&s) {
                        samples.push(s);
                    }
                }
            }
            SigCount {
                id: sha8(&key),
                count: acc.count,
                class,
                status: acc.status,
                location,
                first_ms: acc.first_ms,
                last_ms: acc.last_ms,
                samples,
            }
        })
        .collect()
}

/// What `in_repo` returned is `path:line` for the token's path or a suffix
/// of it, and that line: nothing it adds can come from elsewhere.
fn confirms(got: &str, path: &str, line: usize) -> bool {
    let Some((p, l)) = got.rsplit_once(':') else {
        return false;
    };
    got.len() <= 200
        && l == line.to_string()
        && is_source_path(p)
        && (path == p || path.ends_with(&format!("/{p}")))
}

/// `file.ext:line` tokens in a line, outside dependencies and the runtime.
fn location_candidates(body: &str) -> Vec<(&str, usize)> {
    body.split(|c: char| c.is_whitespace() || c == '\\')
        .filter_map(location_token)
        .filter(|(p, _)| {
            !p.contains("node_modules/") && !p.starts_with("node:") && !p.starts_with("internal/")
        })
        .take(MAX_LOCATION_CANDIDATES)
        .collect()
}

fn location_token(token: &str) -> Option<(&str, usize)> {
    let t = token.trim_matches(|c: char| "()[]{}<>\"'`,;".contains(c));
    let t = t.strip_prefix("file://").unwrap_or(t);
    source_location(t.trim_end_matches([':', '.']))
}

/// `path.ext:line` or `path.ext:line:column`.
fn source_location(t: &str) -> Option<(&str, usize)> {
    let digits = |s: &str| !s.is_empty() && s.len() <= 7 && s.bytes().all(|b| b.is_ascii_digit());
    let (head, last) = t.rsplit_once(':')?;
    let (path, line) = match head.rsplit_once(':') {
        Some((p, l)) if digits(l) && digits(last) => (p, l),
        _ => (head, last),
    };
    if !digits(line) || !is_source_path(path) {
        return None;
    }
    let line: usize = line.parse().ok()?;
    (line > 0).then_some((path, line))
}

/// A relative or absolute file path with a name and an extension.
fn is_source_path(path: &str) -> bool {
    let ok_chars = path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_./@~+-".contains(&b));
    let name = path.rsplit('/').next().unwrap_or_default();
    let ext_ok = name.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && (1..=8).contains(&ext.len())
            && ext.as_bytes()[0].is_ascii_alphabetic()
            && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    });
    !path.is_empty() && path.len() <= 200 && ok_chars && ext_ok && !path.contains("..")
}

/// A line as a zero-tool run may read it: credentials out (the probe
/// redaction), e-mail addresses, IP addresses and URLs replaced, at most
/// [`MAX_SAMPLE_CHARS`].
fn sample(line: &str) -> String {
    let redacted = redact_output(clip_chars(line, SAMPLE_READ_CHARS));
    let mut out = String::new();
    rewrite(&redacted, Mode::Pii, &mut out);
    if out.chars().count() > MAX_SAMPLE_CHARS {
        let mut clipped = clip_chars(&out, MAX_SAMPLE_CHARS - 1)
            .trim_end()
            .to_string();
        clipped.push('…');
        return clipped;
    }
    out
}

// ---- normalisation ------------------------------------------------------

/// The message with everything that differs between two occurrences of the
/// same error replaced: quoted strings `<str>`, URLs `<url>`, e-mail
/// addresses `<email>`, IP addresses `<ip>`, UUIDs and hex of 8 or more
/// `<id>`, numbers `#`, paths `<path>` (a `file.ext:line` keeps its path
/// and gets `:#`), whitespace collapsed.
fn normalise(message: &str) -> String {
    let unquoted = collapse_quotes(message);
    let mut out = String::with_capacity(unquoted.len().min(4 * ID_CHARS));
    for word in unquoted.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        rewrite_word(word, Mode::Id, &mut out);
        if out.len() > 4 * ID_CHARS {
            break;
        }
    }
    out
}

/// Quoted strings, `'…'` only where the quote opens a word (not `don't`).
fn collapse_quotes(text: &str) -> Cow<'_, str> {
    if memchr::memchr3(b'"', b'\'', b'`', text.as_bytes()).is_none() {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut prev: Option<char> = None;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        let opens = matches!(c, '"' | '`') || c == '\'' && !prev.is_some_and(char::is_alphanumeric);
        if opens && let Some(close) = after.find(c) {
            out.push_str("<str>");
            rest = &after[close + c.len_utf8()..];
            prev = Some('>');
            continue;
        }
        out.push(c);
        prev = Some(c);
        rest = after;
    }
    Cow::Owned(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Everything that varies, for a signature's id.
    Id,
    /// Only what points at a person or a machine, for samples.
    Pii,
}

/// Words with single spaces between them.
fn rewrite(text: &str, mode: Mode, out: &mut String) {
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        rewrite_word(word, mode, out);
    }
}

fn is_separator(c: char) -> bool {
    matches!(
        c,
        '=' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | '|' | '"' | '\'' | '`'
    )
}

fn rewrite_word(word: &str, mode: Mode, out: &mut String) {
    // A URL takes the rest of its word, query included.
    if let Some(p) = scheme_at(word) {
        let start = word[..p]
            .char_indices()
            .rev()
            .find(|&(_, c)| !(c.is_ascii_alphanumeric() || "+.-".contains(c)))
            .map_or(0, |(i, c)| i + c.len_utf8());
        let end = word
            .trim_end_matches([
                ')', ']', '}', '>', ',', '.', ';', '"', '\'', '`', ':', '!', '?',
            ])
            .len()
            .max(p + 3);
        if start < p {
            rewrite_word(&word[..start], mode, out);
            out.push_str("<url>");
            out.push_str(&word[end..]);
            return;
        }
    }
    let mut rest = word;
    while let Some(end) = rest.find(is_separator) {
        rewrite_segment(&rest[..end], mode, out);
        let sep = &rest[end..=end];
        out.push_str(sep);
        rest = &rest[end + 1..];
    }
    rewrite_segment(rest, mode, out);
}

fn rewrite_segment(seg: &str, mode: Mode, out: &mut String) {
    let core = seg.trim_end_matches(['.', ':', '!', '?']);
    let trail = &seg[core.len()..];
    if core.is_empty() {
        out.push_str(seg);
        return;
    }
    if scheme_at(core).is_some() {
        out.push_str("<url>");
    } else if let Some((start, end)) = email_span(core) {
        rewrite_segment(&core[..start], mode, out);
        out.push_str("<email>");
        rewrite_segment(&core[end..], mode, out);
    } else if let Some((start, end)) = ipv4_span(core) {
        rewrite_segment(&core[..start], mode, out);
        out.push_str("<ip>");
        rewrite_segment(&core[end..], mode, out);
    } else if core.contains(':') && is_ipv6(core) {
        out.push_str("<ip>");
    } else if mode == Mode::Pii {
        out.push_str(core);
    } else if let Some((path, _)) = source_location(core) {
        out.push_str(path);
        out.push_str(":#");
    } else if core.contains('/') {
        out.push_str("<path>");
    } else {
        rewrite_atoms(core, out);
    }
    out.push_str(trail);
}

/// `local@domain.tld` inside a segment.
fn email_span(s: &str) -> Option<(usize, usize)> {
    let at = s.find('@')?;
    let b = s.as_bytes();
    let local = |c: u8| c.is_ascii_alphanumeric() || b"._%+-".contains(&c);
    let domain = |c: u8| c.is_ascii_alphanumeric() || c == b'.' || c == b'-';
    let mut start = at;
    while start > 0 && local(b[start - 1]) {
        start -= 1;
    }
    let mut end = at + 1;
    while end < b.len() && domain(b[end]) {
        end += 1;
    }
    let host = s[at + 1..end].trim_end_matches('.');
    let end = at + 1 + host.len();
    let tld_ok = host.rsplit_once('.').is_some_and(|(name, tld)| {
        !name.is_empty() && tld.len() >= 2 && tld.bytes().all(|c| c.is_ascii_alphabetic())
    });
    (start < at && tld_ok).then_some((start, end))
}

/// `a.b.c.d` (each at most 255), not part of a longer dotted number.
fn ipv4_span(s: &str) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    // Three dots at least, before the closer look.
    memchr::memchr_iter(b'.', b).nth(2)?;
    (0..b.len())
        .filter(|&i| {
            b[i].is_ascii_digit()
                && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'.'))
        })
        .find_map(|i| ipv4_at(b, i).map(|end| (i, end)))
}

fn ipv4_at(b: &[u8], start: usize) -> Option<usize> {
    let mut at = start;
    for part in 0..4 {
        if part > 0 {
            if b.get(at) != Some(&b'.') {
                return None;
            }
            at += 1;
        }
        let from = at;
        let mut value: u32 = 0;
        while at < b.len() && b[at].is_ascii_digit() {
            value = value * 10 + u32::from(b[at] - b'0');
            at += 1;
            if at - from > 3 {
                return None;
            }
        }
        if at == from || value > 255 {
            return None;
        }
    }
    let continues = b.get(at).is_some_and(|c| {
        c.is_ascii_alphanumeric() || *c == b'.' && b.get(at + 1).is_some_and(u8::is_ascii_digit)
    });
    (!continues).then_some(at)
}

/// Hex groups and colons, at least three colons or a `::` (a time has two).
fn is_ipv6(s: &str) -> bool {
    s.len() >= 3
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        && (s.matches(':').count() >= 3 || s.contains("::"))
        && s.bytes().any(|b| b.is_ascii_digit())
}

/// Letters and digits: UUIDs and hex of 8 or more `<id>`, numbers `#`.
fn rewrite_atoms(s: &str, out: &mut String) {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_alphanumeric() {
            if is_uuid_at(b, i) {
                out.push_str("<id>");
                i += 36;
                continue;
            }
            let start = i;
            while i < b.len() && b[i].is_ascii_alphanumeric() {
                i += 1;
            }
            atom(&s[start..i], out);
        } else {
            let Some(c) = s[i..].chars().next() else {
                break;
            };
            out.push(c);
            i += c.len_utf8();
        }
    }
}

fn is_uuid_at(b: &[u8], i: usize) -> bool {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let mut at = i;
    for (n, len) in GROUPS.iter().enumerate() {
        if n > 0 {
            if b.get(at) != Some(&b'-') {
                return false;
            }
            at += 1;
        }
        let Some(group) = b.get(at..at + len) else {
            return false;
        };
        if !group.iter().all(u8::is_ascii_hexdigit) {
            return false;
        }
        at += len;
    }
    !b.get(at).is_some_and(u8::is_ascii_alphanumeric)
}

fn atom(run: &str, out: &mut String) {
    let b = run.as_bytes();
    let hex = |s: &[u8]| s.iter().all(u8::is_ascii_hexdigit);
    if b.iter().all(u8::is_ascii_digit) {
        out.push('#');
    } else if (run.starts_with("0x") || run.starts_with("0X")) && b.len() > 2 && hex(&b[2..])
        || b.len() >= 8 && hex(b) && b.iter().any(u8::is_ascii_digit)
    {
        out.push_str("<id>");
    } else {
        let mut in_number = false;
        for c in run.chars() {
            if c.is_ascii_digit() {
                if !in_number {
                    out.push('#');
                }
                in_number = true;
            } else {
                out.push(c);
                in_number = false;
            }
        }
    }
}

/// Where `://` starts, found the cheap way: this runs for every word of
/// every error line.
fn scheme_at(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    memchr::memchr_iter(b':', b).find(|&i| b[i + 1..].starts_with(b"//"))
}

fn clip_chars(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    match text.char_indices().nth(max) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

/// One fetch of a log target as stored (`log_windows`): the interval it
/// covered, how many lines it read, and the counts per signature. Never a
/// line of the log.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogWindow {
    pub start_ms: u64,
    pub end_ms: u64,
    /// The window the read asked for: the part of it outside
    /// `start_ms..end_ms` was not seen (`gap` says why).
    pub asked_from_ms: u64,
    pub asked_to_ms: u64,
    pub lines_read: u32,
    pub error_lines: u32,
    /// Why part of the requested window was not seen ([`coverage`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap: Option<String>,
    /// Signature id and its count in this window.
    pub sigs: Vec<(String, u32)>,
    pub client_errors: u32,
    pub unparsed: u32,
    pub truncated: bool,
}

/// What doppel keeps about one signature of a target
/// (`log_signatures`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SignatureState {
    pub id: String,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// Redacted, at most [`MAX_SAMPLES`]: only the developer (⋯ Show
    /// examples) and a zero-tool run see them.
    pub samples: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explained: Option<Explained>,
}

/// What the explain step said about a signature: written from outside
/// text, so only ever shown to the developer or attached to a card marked
/// outside input.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Explained {
    pub what: String,
    #[serde(rename = "where", skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// `bug`, `dependency`, `infrastructure`, `client` or `unknown`.
    pub kind: String,
    pub at_ms: u64,
}

/// Eight hex characters of `text`'s SHA-256.
pub(crate) fn sha8(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .take(4)
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

mod rows;
pub use rows::reduce_rows;

#[cfg(test)]
mod tests;
