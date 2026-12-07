//! Discovery and incremental reading of every harness's usage files.
//!
//! Transcripts are large (gigabytes across a few weeks of heavy use) and
//! append-only, so [`UsageScanner`] keeps, per file, how far it has read and
//! what it parsed. A refresh stats each candidate file and:
//!
//! * skips it when size and mtime are unchanged,
//! * reads only the appended bytes when it grew,
//! * re-reads it from the start when it shrank (rewritten / truncated).
//!
//! Only files modified inside the look-back horizon are candidates, and
//! records older than the horizon are dropped after each pass, so memory is
//! bounded by recent activity rather than history.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use serde::{Deserialize, Deserializer};
use serde_json::Value;

use super::claude::ClaudeParser;
use super::codex::CodexParser;
use super::opencode::{self, DbCache, LegacyCache, ModelCatalog};
use super::time::system_time_ms;
use super::types::{ContextFill, LimitObservation, PlanReading, Usage};
use crate::agent::AgentKind;

/// Session and directory a record belongs to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SourceMeta {
    pub session_id: Option<Arc<str>>,
    pub cwd: Option<Arc<str>>,
}

/// What one file produced so far.
#[derive(Debug, Default)]
pub(crate) struct FileData {
    pub meta: SourceMeta,
    /// Records inside the look-back horizon (pruned after each pass).
    pub events: Vec<Usage>,
    /// Whole-file totals per model, never pruned — a session's usage since
    /// it started, for the per-chat readout. One accumulator per model.
    pub all_time: Vec<Usage>,
    /// Newest provider-limit observation in the file.
    pub limit: Option<LimitObservation>,
    /// Plan-window readings (bounded, see [`MAX_READINGS_PER_FILE`]).
    pub readings: Vec<PlanReading>,
    /// Context fill after the newest main-thread call.
    pub context: Option<ContextFill>,
    /// A Claude Code sub-agent transcript (its context is not the chat's).
    pub is_subagent: bool,
    /// Records ever added (not pruned).
    pub calls: u64,
    models: Vec<Arc<str>>,
}

/// Readings kept per file. Codex stamps one on every turn; only changes are
/// kept, and this caps a pathological file.
pub(crate) const MAX_READINGS_PER_FILE: usize = 512;

impl FileData {
    /// Share one allocation per distinct model id within a file.
    pub(crate) fn intern_model(&mut self, model: &str) -> Arc<str> {
        if let Some(m) = self.models.iter().find(|m| &***m == model) {
            return m.clone();
        }
        let m: Arc<str> = Arc::from(model);
        self.models.push(m.clone());
        m
    }

    /// Add one record: kept for the windows and summed into the whole-file
    /// per-model totals.
    pub(crate) fn record(&mut self, usage: Usage) {
        let acc = match self.all_time.iter_mut().find(|u| u.model == usage.model) {
            Some(acc) => acc,
            None => {
                self.all_time.push(Usage {
                    timestamp_ms: usage.timestamp_ms,
                    model: usage.model.clone(),
                    input_tokens: 0,
                    output_tokens: 0,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    cache_write_1h_tokens: 0,
                    cost_usd: None,
                    dedupe_key: None,
                });
                self.all_time.last_mut().expect("just pushed")
            }
        };
        acc.timestamp_ms = acc.timestamp_ms.max(usage.timestamp_ms);
        acc.input_tokens += usage.input_tokens;
        acc.output_tokens += usage.output_tokens;
        acc.cache_read_tokens += usage.cache_read_tokens;
        acc.cache_write_tokens += usage.cache_write_tokens;
        acc.cache_write_1h_tokens += usage.cache_write_1h_tokens;
        if let Some(c) = usage.cost_usd {
            acc.cost_usd = Some(acc.cost_usd.unwrap_or(0.0) + c);
        }
        self.calls += 1;
        self.events.push(usage);
    }

    /// Keep a reading unless it repeats the previous one of its kind.
    pub(crate) fn push_reading(&mut self, reading: PlanReading) {
        let repeat = self
            .readings
            .iter()
            .rev()
            .find(|r| r.kind == reading.kind)
            .is_some_and(|r| {
                r.resets_at_ms == reading.resets_at_ms
                    && (r.used_percent - reading.used_percent).abs() < f64::EPSILON
            });
        if repeat {
            return;
        }
        if self.readings.len() >= MAX_READINGS_PER_FILE {
            self.readings.remove(0);
        }
        self.readings.push(reading);
    }

    pub(crate) fn observe_limit(&mut self, obs: LimitObservation) {
        if self
            .limit
            .as_ref()
            .is_none_or(|cur| cur.observed_at_ms <= obs.observed_at_ms)
        {
            self.limit = Some(obs);
        }
    }
}

/// Deserialize a token counter that may be an integer, a float, or `null`.
pub(crate) fn lenient_u64<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    let v = Option::<Value>::deserialize(d)?;
    Ok(v.and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_f64().filter(|f| *f > 0.0).map(|f| f as u64))
    })
    .unwrap_or(0))
}

/// A line-oriented transcript parser.
#[derive(Debug)]
pub(crate) enum LineParser {
    Claude(ClaudeParser),
    Codex(CodexParser),
}

impl LineParser {
    pub(crate) fn for_kind(kind: AgentKind) -> Self {
        match kind {
            AgentKind::Codex => Self::Codex(CodexParser::default()),
            _ => Self::Claude(ClaudeParser::default()),
        }
    }

    fn wants(&self, line: &[u8]) -> bool {
        match self {
            Self::Claude(_) => ClaudeParser::wants(line),
            Self::Codex(_) => CodexParser::wants(line),
        }
    }

    fn parse(&mut self, line: &[u8], data: &mut FileData) -> bool {
        match self {
            Self::Claude(p) => p.parse_line(line, data),
            Self::Codex(p) => p.parse_line(line, data),
        }
    }
}

/// Feed every complete line of `path` from byte `offset` on to `parser`.
/// Returns the offset just past the last consumed line. A trailing line with
/// no newline is consumed only if it parses (the writer may still be
/// mid-line; a torn write is retried on the next pass).
pub(crate) fn read_jsonl_from(
    path: &Path,
    offset: u64,
    parser: &mut LineParser,
    data: &mut FileData,
) -> std::io::Result<u64> {
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut consumed = offset;
    let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        let complete = buf.last() == Some(&b'\n');
        let line = buf.trim_ascii();
        if !complete {
            if !line.is_empty() && parser.wants(line) && parser.parse(line, data) {
                consumed += n as u64;
            }
            break;
        }
        if !line.is_empty() && parser.wants(line) {
            parser.parse(line, data);
        }
        consumed += n as u64;
    }
    Ok(consumed)
}

#[derive(Debug)]
struct CachedFile {
    len: u64,
    mtime: SystemTime,
    offset: u64,
    parser: LineParser,
    data: FileData,
}

/// A file with bytes left to read: its new size and mtime, and its state.
struct FileRead {
    path: PathBuf,
    len: u64,
    mtime: SystemTime,
    entry: CachedFile,
}

impl FileRead {
    fn pending(&self) -> u64 {
        self.len.saturating_sub(self.entry.offset)
    }

    fn run(&mut self, horizon_ms: i64) {
        let entry = &mut self.entry;
        match read_jsonl_from(&self.path, entry.offset, &mut entry.parser, &mut entry.data) {
            Ok(offset) => entry.offset = offset,
            Err(e) => {
                tracing::debug!(path = %self.path.display(), error = %e, "usage: read failed");
            }
        }
        entry.len = self.len;
        entry.mtime = self.mtime;
        entry.data.events.retain(|u| u.timestamp_ms >= horizon_ms);
    }
}

/// Below this many bytes to read, threads cost more than they save: the
/// passes after the first only read what was appended since the last one.
const PARALLEL_READ_MIN_BYTES: u64 = 8 * 1024 * 1024;
/// Most threads one read uses, so a first scan does not take every core.
const MAX_READ_THREADS: usize = 8;

/// Read every file in `work`. A read of `parallel_from` bytes or more (the
/// first pass reads a week of transcripts, gigabytes) is spread over
/// threads, one file at a time each, largest first; files are independent,
/// so the result is the same.
fn read_files(mut work: Vec<FileRead>, horizon_ms: i64, parallel_from: u64) -> Vec<FileRead> {
    let total: u64 = work.iter().map(FileRead::pending).sum();
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(MAX_READ_THREADS)
        .min(work.len());
    if threads <= 1 || total < parallel_from {
        for read in &mut work {
            read.run(horizon_ms);
        }
        return work;
    }
    work.sort_unstable_by_key(|r| std::cmp::Reverse(r.pending()));
    let queue = std::sync::Mutex::new(work.into_iter());
    let next = || {
        queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next()
    };
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    while let Some(mut read) = next() {
                        read.run(horizon_ms);
                        done.push(read);
                    }
                    done
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap_or_else(|p| std::panic::resume_unwind(p)))
            .collect()
    })
}

/// Incrementally-read set of JSONL files of one harness.
#[derive(Debug)]
struct JsonlSet {
    kind: AgentKind,
    files: HashMap<PathBuf, CachedFile>,
}

impl JsonlSet {
    fn new(kind: AgentKind) -> Self {
        Self {
            kind,
            files: HashMap::new(),
        }
    }

    fn refresh(&mut self, candidates: Vec<(PathBuf, u64, SystemTime)>, horizon_ms: i64) {
        let mut next: HashMap<PathBuf, CachedFile> = HashMap::with_capacity(candidates.len());
        let mut work: Vec<FileRead> = Vec::new();
        for (path, len, mtime) in candidates {
            let entry = match self.files.remove(&path) {
                Some(mut cached) if cached.len == len && cached.mtime == mtime => {
                    // Unchanged, but the horizon moved on.
                    cached.data.events.retain(|u| u.timestamp_ms >= horizon_ms);
                    next.insert(path, cached);
                    continue;
                }
                Some(cached) if len >= cached.offset => cached,
                _ => CachedFile {
                    len: 0,
                    mtime: SystemTime::UNIX_EPOCH,
                    offset: 0,
                    parser: LineParser::for_kind(self.kind),
                    data: FileData {
                        is_subagent: path.parent().is_some_and(|p| p.ends_with("subagents")),
                        ..FileData::default()
                    },
                },
            };
            work.push(FileRead {
                path,
                len,
                mtime,
                entry,
            });
        }
        for read in read_files(work, horizon_ms, PARALLEL_READ_MIN_BYTES) {
            next.insert(read.path, read.entry);
        }
        self.files = next;
    }

    fn records(&self) -> impl Iterator<Item = (&SourceMeta, &Usage)> {
        self.files
            .values()
            .flat_map(|f| f.data.events.iter().map(move |u| (&f.data.meta, u)))
    }

    fn limits(&self) -> impl Iterator<Item = &LimitObservation> {
        self.files.values().filter_map(|f| f.data.limit.as_ref())
    }

    fn readings(&self) -> impl Iterator<Item = &PlanReading> {
        self.files.values().flat_map(|f| f.data.readings.iter())
    }

    fn session_summary(&self, session_id: &str) -> Option<SessionSummary> {
        let mut out: Option<SessionSummary> = None;
        for f in self
            .files
            .values()
            .filter(|f| f.data.meta.session_id.as_deref() == Some(session_id))
        {
            let s = out.get_or_insert_with(SessionSummary::default);
            for u in &f.data.all_time {
                s.add(u);
            }
            s.calls += f.data.calls;
            if !f.data.is_subagent
                && let Some(ctx) = &f.data.context
                && s.context
                    .as_ref()
                    .is_none_or(|c| c.observed_at_ms <= ctx.observed_at_ms)
            {
                s.context = Some(ctx.clone());
            }
        }
        out
    }
}

/// One harness session's usage across its files (main transcript and
/// sub-agents), per model so it can be priced.
#[derive(Debug, Clone, Default)]
pub struct SessionSummary {
    /// One summed record per model.
    pub by_model: Vec<Usage>,
    pub context: Option<ContextFill>,
    pub calls: u64,
}

impl SessionSummary {
    fn add(&mut self, u: &Usage) {
        match self.by_model.iter_mut().find(|m| m.model == u.model) {
            Some(acc) => {
                acc.timestamp_ms = acc.timestamp_ms.max(u.timestamp_ms);
                acc.input_tokens += u.input_tokens;
                acc.output_tokens += u.output_tokens;
                acc.cache_read_tokens += u.cache_read_tokens;
                acc.cache_write_tokens += u.cache_write_tokens;
                acc.cache_write_1h_tokens += u.cache_write_1h_tokens;
                acc.cost_usd = match (acc.cost_usd, u.cost_usd) {
                    (None, None) => None,
                    (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
                };
            }
            None => self.by_model.push(Usage {
                dedupe_key: None,
                ..u.clone()
            }),
        }
    }

    /// The model of the newest call.
    #[must_use]
    pub fn latest_model(&self) -> Option<&str> {
        self.by_model
            .iter()
            .max_by_key(|u| u.timestamp_ms)
            .and_then(|u| u.model.as_deref())
    }
}

/// Where each harness keeps its files.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageSources {
    /// `…/projects` directories holding Claude Code transcripts.
    pub claude_projects: Vec<PathBuf>,
    /// Codex homes (each holds `sessions/` and `archived_sessions/`).
    pub codex_homes: Vec<PathBuf>,
    /// OpenCode data directory (holds `opencode.db` and `storage/`).
    pub opencode_data: Option<PathBuf>,
    /// OpenCode's local provider/model catalog with default context limits.
    pub opencode_models: Option<PathBuf>,
}

impl UsageSources {
    /// The default locations under `home`, ignoring environment overrides.
    #[must_use]
    pub fn under_home(home: &Path) -> Self {
        Self {
            claude_projects: vec![
                home.join(".claude").join("projects"),
                home.join(".config").join("claude").join("projects"),
            ],
            codex_homes: vec![home.join(".codex")],
            opencode_data: Some(home.join(".local").join("share").join("opencode")),
            opencode_models: Some(home.join(".cache").join("opencode").join("models.json")),
        }
    }

    /// Default locations plus the harnesses' own environment overrides:
    /// `CLAUDE_CONFIG_DIR` (comma-separated), `CODEX_HOME`, `XDG_DATA_HOME`,
    /// and `XDG_CACHE_HOME`.
    #[must_use]
    pub fn discover(home: &Path) -> Self {
        let mut sources = Self::under_home(home);
        if let Ok(dirs) = std::env::var("CLAUDE_CONFIG_DIR") {
            for dir in dirs.split(',').map(str::trim).filter(|d| !d.is_empty()) {
                let projects = PathBuf::from(dir).join("projects");
                if !sources.claude_projects.contains(&projects) {
                    sources.claude_projects.push(projects);
                }
            }
        }
        if let Ok(dir) = std::env::var("CODEX_HOME")
            && !dir.trim().is_empty()
        {
            sources.codex_homes = vec![PathBuf::from(dir.trim())];
        }
        if let Ok(dir) = std::env::var("XDG_DATA_HOME")
            && !dir.trim().is_empty()
        {
            sources.opencode_data = Some(PathBuf::from(dir.trim()).join("opencode"));
        }
        if let Ok(dir) = std::env::var("XDG_CACHE_HOME")
            && !dir.trim().is_empty()
        {
            sources.opencode_models = Some(
                PathBuf::from(dir.trim())
                    .join("opencode")
                    .join("models.json"),
            );
        }
        sources
    }

    /// Whether `kind` has any data directory on disk.
    #[must_use]
    pub fn has_data(&self, kind: AgentKind) -> bool {
        match kind {
            AgentKind::ClaudeCode => self.claude_projects.iter().any(|p| p.is_dir()),
            AgentKind::Codex => self.codex_homes.iter().any(|p| p.is_dir()),
            AgentKind::OpenCode => self.opencode_data.as_ref().is_some_and(|p| p.is_dir()),
            AgentKind::Shell => false,
        }
    }
}

fn stat_file(path: PathBuf, horizon_ms: i64, out: &mut Vec<(PathBuf, u64, SystemTime)>) -> bool {
    let Ok(meta) = std::fs::metadata(&path) else {
        return false;
    };
    let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    if !meta.is_file() || system_time_ms(mtime) < horizon_ms {
        return false;
    }
    out.push((path, meta.len(), mtime));
    true
}

fn jsonl_children(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl"))
                .collect()
        })
        .unwrap_or_default()
}

/// `<projects>/<encoded-cwd>/<session>.jsonl` plus, for sessions that are
/// themselves inside the horizon, `<session>/subagents/*.jsonl` (a sub-agent
/// only runs while its parent session is being appended to).
pub(crate) fn claude_candidates(
    roots: &[PathBuf],
    horizon_ms: i64,
) -> Vec<(PathBuf, u64, SystemTime)> {
    let mut out = Vec::new();
    for root in roots {
        let Ok(projects) = std::fs::read_dir(root) else {
            continue;
        };
        for project in projects.flatten() {
            let dir = project.path();
            if !dir.is_dir() {
                continue;
            }
            for session in jsonl_children(&dir) {
                let sub = session.with_extension("").join("subagents");
                if stat_file(session, horizon_ms, &mut out) {
                    for agent in jsonl_children(&sub) {
                        stat_file(agent, horizon_ms, &mut out);
                    }
                }
            }
        }
    }
    out
}

/// `sessions/<Y>/<M>/<D>/rollout-*.jsonl` and `archived_sessions/rollout-*.jsonl`.
/// Every rollout is stat'ed: a resumed session appends to the file of the
/// day it was *created*, so the day directories cannot be pruned by name.
pub(crate) fn codex_candidates(
    homes: &[PathBuf],
    horizon_ms: i64,
) -> Vec<(PathBuf, u64, SystemTime)> {
    fn is_rollout(p: &Path) -> bool {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("rollout-"))
    }
    fn subdirs(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|e| {
                e.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default()
    }
    let mut out = Vec::new();
    for home in homes {
        for year in subdirs(&home.join("sessions")) {
            for month in subdirs(&year) {
                for day in subdirs(&month) {
                    for file in jsonl_children(&day).into_iter().filter(|p| is_rollout(p)) {
                        stat_file(file, horizon_ms, &mut out);
                    }
                }
            }
        }
        for file in jsonl_children(&home.join("archived_sessions"))
            .into_iter()
            .filter(|p| is_rollout(p))
        {
            stat_file(file, horizon_ms, &mut out);
        }
    }
    out
}

#[derive(Debug, Default)]
struct OpenCodeState {
    db: DbCache,
    legacy: LegacyCache,
    models: ModelCatalog,
}

impl OpenCodeState {
    fn refresh(&mut self, data_dir: &Path, models: Option<&Path>, horizon_ms: i64) {
        self.db.refresh(&data_dir.join("opencode.db"), horizon_ms);
        self.legacy.refresh(&data_dir.join("storage"), horizon_ms);
        if let Some(path) = models {
            self.models.refresh(path);
        }
    }

    fn records(&self) -> impl Iterator<Item = (&SourceMeta, &Usage)> {
        self.db
            .records()
            .chain(self.legacy.records())
            .map(|(m, u, _)| (m, u))
    }
}

/// Long-lived, incrementally refreshed view of every harness's recent usage.
#[derive(Debug)]
pub struct UsageScanner {
    sources: UsageSources,
    claude: JsonlSet,
    codex: JsonlSet,
    opencode: OpenCodeState,
}

impl UsageScanner {
    #[must_use]
    pub fn new(sources: UsageSources) -> Self {
        Self {
            sources,
            claude: JsonlSet::new(AgentKind::ClaudeCode),
            codex: JsonlSet::new(AgentKind::Codex),
            opencode: OpenCodeState::default(),
        }
    }

    #[must_use]
    pub fn sources(&self) -> &UsageSources {
        &self.sources
    }

    /// Bring `kinds` up to date, keeping records at or after `horizon_ms`.
    /// Kinds not listed are dropped from memory (harness uninstalled, or the
    /// feature switched off).
    pub fn refresh(&mut self, kinds: &[AgentKind], horizon_ms: i64) {
        if kinds.contains(&AgentKind::ClaudeCode) {
            let candidates = claude_candidates(&self.sources.claude_projects, horizon_ms);
            self.claude.refresh(candidates, horizon_ms);
        } else {
            self.claude.files.clear();
        }
        if kinds.contains(&AgentKind::Codex) {
            let candidates = codex_candidates(&self.sources.codex_homes, horizon_ms);
            self.codex.refresh(candidates, horizon_ms);
        } else {
            self.codex.files.clear();
        }
        match (
            &self.sources.opencode_data,
            kinds.contains(&AgentKind::OpenCode),
        ) {
            (Some(dir), true) => {
                self.opencode
                    .refresh(dir, self.sources.opencode_models.as_deref(), horizon_ms);
            }
            _ => self.opencode = OpenCodeState::default(),
        }
    }

    /// Every retained record of `kind` with the session / directory it
    /// belongs to. May contain the same API call twice; the report
    /// de-duplicates.
    pub fn records(&self, kind: AgentKind) -> Box<dyn Iterator<Item = (&SourceMeta, &Usage)> + '_> {
        match kind {
            AgentKind::ClaudeCode => Box::new(self.claude.records()),
            AgentKind::Codex => Box::new(self.codex.records()),
            AgentKind::OpenCode => Box::new(self.opencode.records()),
            AgentKind::Shell => Box::new(std::iter::empty()),
        }
    }

    /// Every plan-window reading found in `kind`'s transcripts.
    #[must_use]
    pub fn readings(&self, kind: AgentKind) -> Vec<PlanReading> {
        match kind {
            AgentKind::ClaudeCode => self.claude.readings().cloned().collect(),
            AgentKind::Codex => self.codex.readings().cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// Whole-session usage of one harness session. Claude Code and Codex
    /// use entire transcript files (including sub-agents) tracked by the
    /// scanner. OpenCode reads the requested session directly.
    #[must_use]
    pub fn session_summary(&self, kind: AgentKind, session_id: &str) -> Option<SessionSummary> {
        match kind {
            AgentKind::ClaudeCode => self.claude.session_summary(session_id),
            AgentKind::Codex => self.codex.session_summary(session_id),
            AgentKind::OpenCode => {
                let dir = self.sources.opencode_data.as_ref()?;
                let records = opencode::session_records(dir, session_id)?;
                let mut out: Option<SessionSummary> = None;
                let mut seen = std::collections::HashSet::new();
                let mut latest: Option<(&Usage, Option<&str>)> = None;
                for (_, u, provider) in &records {
                    if let Some(k) = u.dedupe_key
                        && !seen.insert(k)
                    {
                        continue;
                    }
                    let s = out.get_or_insert_with(SessionSummary::default);
                    s.add(u);
                    s.calls += 1;
                    if u.output_tokens > 0
                        && latest.is_none_or(|(last, _)| last.timestamp_ms < u.timestamp_ms)
                    {
                        latest = Some((u, provider.as_deref()));
                    }
                }
                if let Some((usage, provider)) = latest
                    && let Some(s) = &mut out
                {
                    s.context = self.opencode.models.context(usage, provider);
                }
                out
            }
            AgentKind::Shell => None,
        }
    }

    /// Any usage record of `kind` within the horizon.
    #[must_use]
    pub fn has_records(&self, kind: AgentKind) -> bool {
        self.records(kind).next().is_some()
    }

    /// The newest provider-limit observation for `kind`, if any.
    #[must_use]
    pub fn latest_limits(&self, kind: AgentKind) -> Option<&LimitObservation> {
        let set = match kind {
            AgentKind::ClaudeCode => &self.claude,
            AgentKind::Codex => &self.codex,
            _ => return None,
        };
        set.limits().max_by_key(|o| o.observed_at_ms)
    }

    /// `(claude files, codex files, opencode records)` currently held —
    /// diagnostics for the refresh log line.
    #[must_use]
    pub fn tracked(&self) -> (usize, usize, usize) {
        (
            self.claude.files.len(),
            self.codex.files.len(),
            self.opencode.records().count(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const LINE_A: &str = r#"{"type":"assistant","timestamp":"2026-12-01T09:00:00.000Z","sessionId":"s1","cwd":"/w","requestId":"r1","message":{"id":"m1","model":"claude-sonnet-5-5","usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#;
    const LINE_B: &str = r#"{"type":"assistant","timestamp":"2026-12-01T09:05:00.000Z","sessionId":"s1","cwd":"/w","requestId":"r2","message":{"id":"m2","model":"claude-sonnet-5-5","usage":{"input_tokens":20,"output_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}"#;

    fn claude_home() -> (tempfile::TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/projects/-w");
        std::fs::create_dir_all(&dir).unwrap();
        (home, dir)
    }

    fn total(scanner: &UsageScanner, kind: AgentKind) -> u64 {
        scanner.records(kind).map(|(_, u)| u.total_tokens()).sum()
    }

    #[test]
    fn reads_appended_bytes_and_waits_for_torn_lines() {
        let (home, dir) = claude_home();
        let file = dir.join("s1.jsonl");
        std::fs::write(&file, format!("{LINE_A}\n")).unwrap();
        let mut scanner = UsageScanner::new(UsageSources::under_home(home.path()));
        scanner.refresh(&[AgentKind::ClaudeCode], 0);
        assert_eq!(total(&scanner, AgentKind::ClaudeCode), 15);

        // Half a line: not consumed yet.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        let (head, tail) = LINE_B.split_at(40);
        f.write_all(head.as_bytes()).unwrap();
        f.flush().unwrap();
        scanner.refresh(&[AgentKind::ClaudeCode], 0);
        assert_eq!(total(&scanner, AgentKind::ClaudeCode), 15);

        // Rest of the line arrives: picked up exactly once.
        f.write_all(format!("{tail}\n").as_bytes()).unwrap();
        f.flush().unwrap();
        scanner.refresh(&[AgentKind::ClaudeCode], 0);
        assert_eq!(total(&scanner, AgentKind::ClaudeCode), 40);
        scanner.refresh(&[AgentKind::ClaudeCode], 0);
        assert_eq!(total(&scanner, AgentKind::ClaudeCode), 40);
    }

    #[test]
    fn a_threaded_read_matches_a_sequential_one() {
        let (_home, dir) = claude_home();
        let mut paths = Vec::new();
        for i in 0..12 {
            let path = dir.join(format!("s{i}.jsonl"));
            let mut body = String::new();
            for n in 0..=i {
                body.push_str(&LINE_A.replace("\"m1\"", &format!("\"m{n}\"")));
                body.push('\n');
            }
            if i == 5 {
                body.push_str(&LINE_B[..40]); // a torn trailing write
            }
            std::fs::write(&path, body).unwrap();
            paths.push(path);
        }
        let work = || {
            paths
                .iter()
                .map(|path| {
                    let meta = std::fs::metadata(path).unwrap();
                    FileRead {
                        path: path.clone(),
                        len: meta.len(),
                        mtime: meta.modified().unwrap(),
                        entry: CachedFile {
                            len: 0,
                            mtime: SystemTime::UNIX_EPOCH,
                            offset: 0,
                            parser: LineParser::for_kind(AgentKind::ClaudeCode),
                            data: FileData::default(),
                        },
                    }
                })
                .collect::<Vec<_>>()
        };
        let summary = |reads: Vec<FileRead>| {
            let mut out: Vec<_> = reads
                .into_iter()
                .map(|r| {
                    let tokens: u64 = r.entry.data.events.iter().map(Usage::total_tokens).sum();
                    (
                        r.path,
                        r.entry.offset,
                        r.entry.len,
                        r.entry.data.calls,
                        tokens,
                    )
                })
                .collect();
            out.sort();
            out
        };
        let sequential = summary(read_files(work(), 0, u64::MAX));
        let threaded = summary(read_files(work(), 0, 0));
        assert_eq!(sequential.len(), 12);
        assert_eq!(sequential, threaded);
        // The torn line stays unread; every whole line is counted once.
        let torn = &threaded.iter().find(|r| r.0.ends_with("s5.jsonl")).unwrap();
        assert!(torn.1 < torn.2);
        assert_eq!(threaded.iter().map(|r| r.3).sum::<u64>(), 78);
    }

    #[test]
    fn a_rewritten_file_is_reread_from_scratch() {
        let (home, dir) = claude_home();
        let file = dir.join("s1.jsonl");
        std::fs::write(&file, format!("{LINE_A}\n{LINE_B}\n")).unwrap();
        let mut scanner = UsageScanner::new(UsageSources::under_home(home.path()));
        scanner.refresh(&[AgentKind::ClaudeCode], 0);
        assert_eq!(total(&scanner, AgentKind::ClaudeCode), 40);
        std::fs::write(&file, format!("{LINE_A}\n")).unwrap();
        scanner.refresh(&[AgentKind::ClaudeCode], 0);
        assert_eq!(total(&scanner, AgentKind::ClaudeCode), 15);
    }

    #[test]
    fn horizon_drops_old_records_and_kinds_can_be_released() {
        let (home, dir) = claude_home();
        std::fs::write(dir.join("s1.jsonl"), format!("{LINE_A}\n{LINE_B}\n")).unwrap();
        let mut scanner = UsageScanner::new(UsageSources::under_home(home.path()));
        let between = crate::usage::time::parse_rfc3339_ms("2026-12-01T09:01:00Z").unwrap();
        scanner.refresh(&[AgentKind::ClaudeCode], 0);
        assert_eq!(total(&scanner, AgentKind::ClaudeCode), 40);
        // The file is unchanged; the moving horizon still ages records out.
        scanner.refresh(&[AgentKind::ClaudeCode], between);
        assert_eq!(total(&scanner, AgentKind::ClaudeCode), 25);
        scanner.refresh(&[], between);
        assert_eq!(total(&scanner, AgentKind::ClaudeCode), 0);
    }

    #[test]
    fn opencode_chat_uses_whole_session_totals_and_latest_call_for_context() {
        use super::opencode::tests::{ASSISTANT, write_db};

        let home = tempfile::tempdir().unwrap();
        let sources = UsageSources::under_home(home.path());
        let models = sources.opencode_models.as_ref().unwrap();
        std::fs::create_dir_all(models.parent().unwrap()).unwrap();
        std::fs::write(
            models,
            r#"{
                "openai": {"models":{"gpt-5.5":{"limit":{"context":400000}}}},
                "github-copilot": {"models":{"gpt-5.5":{"limit":{"context":200000}}}}
            }"#,
        )
        .unwrap();
        let dir = sources.opencode_data.as_ref().unwrap();
        let legacy = dir.join("storage/message/ses_1");
        std::fs::create_dir_all(&legacy).unwrap();
        let old = ASSISTANT
            .replace("msg_a1", "msg_old")
            .replace("1782122631588", "1000");
        write_db(
            &dir.join("opencode.db"),
            &[
                ("msg_old", "ses_1", 1_000, &old),
                ("msg_a1", "ses_1", 1_782_122_631_588, ASSISTANT),
            ],
            &[],
        );
        let mut scanner = UsageScanner::new(sources);
        scanner.refresh(&[AgentKind::OpenCode], 2_000);
        assert_eq!(total(&scanner, AgentKind::OpenCode), 31_485);
        std::fs::write(legacy.join("msg_old.json"), &old).unwrap();
        let summary = scanner
            .session_summary(AgentKind::OpenCode, "ses_1")
            .unwrap();
        assert_eq!(summary.calls, 2);
        assert_eq!(
            summary
                .by_model
                .iter()
                .map(Usage::total_tokens)
                .sum::<u64>(),
            62_970
        );
        let context = summary.context.unwrap();
        assert_eq!(context.window_tokens, 200_000);
        assert_eq!(context.used_tokens, 31_485);
        assert_eq!(context.observed_at_ms, 1_782_122_631_588);
        assert!(context.estimated);
    }

    #[test]
    fn subagent_transcripts_are_included() {
        let (home, dir) = claude_home();
        std::fs::write(dir.join("s1.jsonl"), format!("{LINE_A}\n")).unwrap();
        let sub = dir.join("s1/subagents");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("agent-x.jsonl"), format!("{LINE_B}\n")).unwrap();
        let candidates =
            claude_candidates(&UsageSources::under_home(home.path()).claude_projects, 0);
        assert_eq!(candidates.len(), 2);
    }

    #[test]
    fn codex_rollouts_are_found_in_day_dirs_and_the_archive() {
        let home = tempfile::tempdir().unwrap();
        let day = home.path().join(".codex/sessions/2026/12/01");
        let archive = home.path().join(".codex/archived_sessions");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::write(day.join("rollout-a.jsonl"), "{}\n").unwrap();
        std::fs::write(day.join("notes.jsonl"), "{}\n").unwrap();
        std::fs::write(archive.join("rollout-b.jsonl"), "{}\n").unwrap();
        let found = codex_candidates(&UsageSources::under_home(home.path()).codex_homes, 0);
        assert_eq!(found.len(), 2);
        assert!(
            codex_candidates(&UsageSources::under_home(home.path()).codex_homes, i64::MAX)
                .is_empty()
        );
    }
}
