//! Per-harness model discovery for the cross-review picker.
//!
//! Each harness exposes a different surface for "which models can I run?":
//!
//! * **Claude Code** — no `claude models` subcommand and no per-account list
//!   endpoint, but the installed `claude` binary names every model it knows.
//!   We scan the whole binary for `claude-<family>-<major>[-<minor>]` ids and
//!   offer each family's two newest versions under their names ("Opus 5.5",
//!   id `claude-opus-5-5`). The family is not a fixed list, so a new one
//!   shows up with the release that brings it. Only when the scan finds
//!   nothing (binary missing, unreadable) callers get the aliases the CLI
//!   resolves itself (`opus`, `sonnet`, `haiku`). Effort levels
//!   (`--effort low|medium|high|xhigh|max`) are static.
//! * **Codex** — read `~/.codex/models_cache.json`, which Codex itself
//!   maintains (HTTP-fetched, ETagged). Each entry carries `slug`,
//!   `display_name`, `default_reasoning_level`, `supported_reasoning_levels[]`,
//!   `visibility`. We filter `visibility == "list"` and sort by `priority`.
//! * **OpenCode** — shell out to `opencode models`, which prints one
//!   `provider/model` slug per line. Effort/thinking is per-provider-family
//!   in `opencode.json` and is out of scope for v1; we only return the
//!   model list. On any spawn / timeout / non-zero exit we fall back to a
//!   curated list (`opencode_fallback`) so the picker is never empty.
//!
//! All discovery runs in async functions because Codex's JSON read and
//! OpenCode's child-process spawn benefit from non-blocking IO and a hard
//! timeout. Callers (the Tauri command + tests) await once.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::time::timeout;
use tracing::warn;

use crate::agent::AgentKind;

/// Wire shape for a single picker entry. `id` is what we pass to the harness
/// (e.g. `opus`, `claude-sonnet-4-6`, `gpt-5.4`, `github-copilot/claude-opus-4.7`);
/// `label` is what the picker shows.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HarnessModel {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

/// Effort levels the `claude` CLI accepts via `--effort <level>`. Per-model
/// availability is not surfaced anywhere; we apply the full set uniformly.
pub const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Reasoning-effort levels we expose for OpenCode-served models. OpenCode
/// itself plumbs effort per provider in `opencode.json`
/// (`provider.options.reasoning.effort`); the modern providers it routes
/// to (Anthropic, GPT-5 family, github-copilot) all accept this trio.
/// Apply uniformly to every discovered/fallback OpenCode slug — the
/// downstream `modelOverride` is dropped silently if a provider doesn't
/// honour reasoning, so a uniform set is safe for v1.
pub const OPENCODE_EFFORTS: [&str; 3] = ["low", "medium", "high"];

/// Hard timeout for `opencode models`. The hot path is ~1.5 s on a fast
/// machine; a cold models.dev cache (HTTP fetch on first run after
/// install) can push closer to this cap.
const OPENCODE_TIMEOUT: Duration = Duration::from_secs(8);

/// How often an id must occur in the `claude` binary to count as a model it
/// offers. Real ids occur dozens of times (tables, prompts, pricing); a string
/// that only looks like one (a test fixture, a concatenation) once or twice.
const CLAUDE_MIN_OCCURRENCES: usize = 3;

/// Versions offered per family, newest first.
const CLAUDE_VERSIONS_PER_FAMILY: usize = 2;

/// Families in the order the picker lists them. A family not named here comes
/// after these; Mythos is last because only approved organizations can run it.
const CLAUDE_FAMILY_ORDER: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];
const CLAUDE_FAMILY_LAST: &str = "mythos";

/// Discover the available models for `kind`. Async because two of the three
/// providers do IO with timeouts.
pub async fn list_models(kind: AgentKind) -> Vec<HarnessModel> {
    match kind {
        AgentKind::ClaudeCode => claude_models().await,
        AgentKind::Codex => codex_models().await,
        AgentKind::OpenCode => opencode_models().await,
        AgentKind::Shell => Vec::new(),
    }
}

// ---- Claude Code -----------------------------------------------------------

fn claude_efforts() -> Vec<String> {
    CLAUDE_EFFORTS.iter().map(|s| (*s).to_string()).collect()
}

/// The aliases the CLI resolves to its latest models: what the picker offers
/// when the binary could not be read for the versions themselves.
fn claude_curated() -> Vec<HarnessModel> {
    [
        ("opus", "Opus (latest)"),
        ("sonnet", "Sonnet (latest)"),
        ("haiku", "Haiku (latest)"),
    ]
    .iter()
    .map(|(id, label)| HarnessModel {
        id: (*id).to_string(),
        label: (*label).to_string(),
        supported_efforts: claude_efforts(),
        default_effort: Some("medium".to_string()),
    })
    .collect()
}

async fn claude_models() -> Vec<HarnessModel> {
    let Some(path) = locate_claude_binary().await else {
        return claude_curated();
    };
    let scanned = tokio::task::spawn_blocking(move || scan_claude_binary(&path)).await;
    match scanned {
        Ok(Ok(counts)) => {
            let models = claude_models_from(&counts);
            if models.is_empty() {
                claude_curated()
            } else {
                models
            }
        }
        Ok(Err(e)) => {
            warn!(error = %e, "could not scan the claude binary for its models");
            claude_curated()
        }
        Err(_) => claude_curated(),
    }
}

/// Resolve the installed `claude` binary by following `which claude` through
/// any symlinks. Returns `None` when claude isn't on `PATH`.
async fn locate_claude_binary() -> Option<PathBuf> {
    let p = which::which("claude").ok()?;
    Some(tokio::fs::canonicalize(&p).await.unwrap_or(p))
}

/// A model version named in the binary: `claude-<family>-<major>[-<minor>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ClaudeVersion {
    family: String,
    major: u32,
    minor: Option<u32>,
}

impl ClaudeVersion {
    /// Parse a plain version id. Dated builds (`-20251001`), cloud forms
    /// (`@…`, `-v1`) and anything else that is not exactly a family and a
    /// version of one or two short numbers is not one.
    fn parse(id: &str) -> Option<Self> {
        let mut parts = id.strip_prefix("claude-")?.split('-');
        let family = parts.next()?;
        if family.is_empty() || !family.bytes().all(|b| b.is_ascii_lowercase()) {
            return None;
        }
        let number = |part: &str| -> Option<u32> {
            if part.is_empty() || part.len() > 2 || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        };
        let major = number(parts.next()?)?;
        let minor = match parts.next() {
            Some(part) => Some(number(part)?),
            None => None,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            family: family.to_string(),
            major,
            minor,
        })
    }

    fn id(&self) -> String {
        match self.minor {
            Some(minor) => format!("claude-{}-{}-{minor}", self.family, self.major),
            None => format!("claude-{}-{}", self.family, self.major),
        }
    }

    /// "Opus 5.5", "Sonnet 5".
    fn label(&self) -> String {
        let mut name = self.family.clone();
        if let Some(first) = name.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        match self.minor {
            Some(minor) => format!("{name} {}.{minor}", self.major),
            None => format!("{name} {}", self.major),
        }
    }

    fn family_rank(&self) -> usize {
        if self.family == CLAUDE_FAMILY_LAST {
            return usize::MAX;
        }
        CLAUDE_FAMILY_ORDER
            .iter()
            .position(|family| *family == self.family)
            .unwrap_or(CLAUDE_FAMILY_ORDER.len())
    }
}

/// The picker's list from how often each id occurs in the binary: per
/// family the newest versions that occur often enough to be real, families
/// in [`CLAUDE_FAMILY_ORDER`].
fn claude_models_from(counts: &std::collections::HashMap<String, usize>) -> Vec<HarnessModel> {
    let mut versions: Vec<ClaudeVersion> = counts
        .iter()
        .filter(|(_, count)| **count >= CLAUDE_MIN_OCCURRENCES)
        .filter_map(|(id, _)| ClaudeVersion::parse(id))
        .collect();
    versions.sort_by(|a, b| {
        (a.family_rank(), &a.family)
            .cmp(&(b.family_rank(), &b.family))
            .then_with(|| (b.major, b.minor).cmp(&(a.major, a.minor)))
    });
    let mut out: Vec<HarnessModel> = Vec::new();
    let mut family = String::new();
    let mut taken = 0;
    for version in versions {
        if version.family != family {
            family.clone_from(&version.family);
            taken = 0;
        }
        if taken == CLAUDE_VERSIONS_PER_FAMILY {
            continue;
        }
        taken += 1;
        out.push(HarnessModel {
            id: version.id(),
            label: version.label(),
            supported_efforts: claude_efforts(),
            default_effort: Some("medium".to_string()),
        });
    }
    out
}

/// Count every `claude-…` id in the binary. The whole file is read (the ids
/// sit hundreds of megabytes in), in 1 MiB chunks with an overlap so an id
/// across a chunk boundary is counted once and whole. Blocking: run it on the
/// blocking pool.
fn scan_claude_binary(path: &Path) -> std::io::Result<std::collections::HashMap<String, usize>> {
    use std::io::Read;

    const CHUNK: usize = 1024 * 1024;
    const OVERLAP: usize = 64;
    let mut file = std::fs::File::open(path)?;
    let mut counts = std::collections::HashMap::new();
    let mut buf: Vec<u8> = Vec::with_capacity(CHUNK + OVERLAP);
    let mut carried = 0;
    loop {
        buf.resize(carried + CHUNK, 0);
        let n = file.read(&mut buf[carried..])?;
        buf.truncate(carried + n);
        let last = n == 0;
        count_claude_ids(&buf, carried, last, &mut counts);
        if last {
            break;
        }
        let keep = buf.len().saturating_sub(OVERLAP);
        buf.drain(..keep);
        carried = buf.len();
    }
    Ok(counts)
}

/// Count the ids in `bytes`, whose first `carried` bytes were already seen at
/// the end of the chunk before. An id that ends where `bytes` ends may go on
/// in the next chunk, so it is left for that one (unless this is the `last`);
/// an id that ended inside the carried bytes was counted there.
fn count_claude_ids(
    bytes: &[u8],
    carried: usize,
    last: bool,
    counts: &mut std::collections::HashMap<String, usize>,
) {
    const NEEDLE: &[u8] = b"claude-";
    let mut i = 0;
    while let Some(offset) = bytes[i..].iter().position(|b| *b == NEEDLE[0]) {
        let start = i + offset;
        if !bytes[start..].starts_with(NEEDLE) {
            i = start + 1;
            continue;
        }
        let mut end = start + NEEDLE.len();
        while end < bytes.len() && is_claude_id_byte(bytes[end]) {
            end += 1;
        }
        i = end;
        if end < carried || (end == bytes.len() && !last) {
            continue;
        }
        if let Ok(id) = std::str::from_utf8(&bytes[start..end])
            && ClaudeVersion::parse(id).is_some()
        {
            *counts.entry(id.to_string()).or_insert(0) += 1;
        }
    }
}

/// A byte of a plain version id. `[` (`[1m]`), `@` and `.` end it, so those
/// forms count towards the version they are a form of.
fn is_claude_id_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'
}

// ---- Codex -----------------------------------------------------------------

#[derive(Deserialize)]
struct CodexCache {
    models: Vec<CodexModel>,
}

#[derive(Deserialize)]
struct CodexModel {
    slug: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    default_reasoning_level: Option<String>,
    #[serde(default)]
    supported_reasoning_levels: Vec<CodexEffort>,
    #[serde(default)]
    visibility: Option<String>,
    #[serde(default)]
    priority: Option<i64>,
}

#[derive(Deserialize)]
struct CodexEffort {
    effort: String,
}

async fn codex_models() -> Vec<HarnessModel> {
    let path = codex_models_cache_path();
    let bytes = match tokio::fs::read(&path).await {
        Ok(b) => b,
        Err(_) => return codex_fallback(),
    };
    let cache: CodexCache = match serde_json::from_slice(&bytes) {
        Ok(c) => c,
        Err(_) => return codex_fallback(),
    };
    let mut entries: Vec<CodexModel> = cache
        .models
        .into_iter()
        .filter(|m| m.visibility.as_deref() == Some("list"))
        .collect();
    // Higher priority first (the cache uses `priority`: lower number ≈ default
    // pinned, but the user-visible expectation is "most-relevant on top". The
    // observed cache puts default models at priority 1–2, ascending; sort
    // ascending so the default appears first).
    entries.sort_by_key(|m| m.priority.unwrap_or(i64::MAX));
    let out: Vec<HarnessModel> = entries
        .into_iter()
        .map(|m| {
            let supported_efforts: Vec<String> = m
                .supported_reasoning_levels
                .into_iter()
                .map(|e| e.effort)
                .collect();
            let label = m.display_name.unwrap_or_else(|| m.slug.clone());
            HarnessModel {
                id: m.slug,
                label,
                supported_efforts,
                default_effort: m.default_reasoning_level,
            }
        })
        .collect();
    if out.is_empty() {
        codex_fallback()
    } else {
        out
    }
}

fn codex_fallback() -> Vec<HarnessModel> {
    let efforts = vec![
        "low".to_string(),
        "medium".to_string(),
        "high".to_string(),
        "xhigh".to_string(),
    ];
    vec![
        HarnessModel {
            id: "gpt-5.4".to_string(),
            label: "gpt-5.4".to_string(),
            supported_efforts: efforts.clone(),
            default_effort: Some("medium".to_string()),
        },
        HarnessModel {
            id: "gpt-5.3-codex".to_string(),
            label: "gpt-5.3-codex".to_string(),
            supported_efforts: efforts,
            default_effort: Some("medium".to_string()),
        },
    ]
}

fn codex_models_cache_path() -> PathBuf {
    home_dir()
        .unwrap_or_else(|| PathBuf::from("/"))
        .join(".codex")
        .join("models_cache.json")
}

// ---- OpenCode --------------------------------------------------------------

async fn opencode_models() -> Vec<HarnessModel> {
    let mut cmd = Command::new("opencode");
    cmd.args(["models"]);
    let fut = cmd.output();
    let output = match timeout(OPENCODE_TIMEOUT, fut).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            warn!(error = %e, "opencode_models: spawn failed; using fallback");
            return opencode_fallback();
        }
        Err(_) => {
            warn!(timeout = ?OPENCODE_TIMEOUT, "opencode_models: timed out; using fallback");
            return opencode_fallback();
        }
    };
    if !output.status.success() {
        warn!(
            status = ?output.status.code(),
            stderr = %String::from_utf8_lossy(&output.stderr).trim(),
            "opencode_models: non-zero exit; using fallback",
        );
        return opencode_fallback();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let models = parse_opencode_models(&stdout);
    if models.is_empty() {
        warn!(
            stdout_len = stdout.len(),
            "opencode_models: parser produced zero entries; using fallback",
        );
        return opencode_fallback();
    }
    models
}

/// Curated fallback list when `opencode models` cannot be queried (binary
/// missing, timeout, non-zero exit, unparsable output). Slugs verified
/// against a current `opencode models` listing — common enough to be
/// available on most accounts. The picker still works the moment the
/// user clicks the refresh button (or when discovery succeeds on a
/// later attempt).
fn opencode_fallback() -> Vec<HarnessModel> {
    let efforts: Vec<String> = OPENCODE_EFFORTS.iter().map(|s| (*s).to_string()).collect();
    [
        "opencode/big-pickle",
        "github-copilot/claude-opus-4.7",
        "github-copilot/claude-sonnet-4.6",
        "github-copilot/claude-haiku-4.5",
        "github-copilot/gpt-5.4",
    ]
    .iter()
    .map(|slug| HarnessModel {
        id: (*slug).to_string(),
        label: (*slug).to_string(),
        supported_efforts: efforts.clone(),
        default_effort: Some("medium".to_string()),
    })
    .collect()
}

fn parse_opencode_models(stdout: &str) -> Vec<HarnessModel> {
    let efforts: Vec<String> = OPENCODE_EFFORTS.iter().map(|s| (*s).to_string()).collect();
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in stdout.lines() {
        // `opencode models` prints one `provider/model` slug per line. Take
        // the first whitespace-delimited token and trust the slash as a
        // sentinel — any banner / header line lacks it. Robust to the
        // verbose mode's metadata columns too, in case a caller adds them.
        let token = line.split_whitespace().next().unwrap_or("").trim();
        if !token.contains('/') {
            continue;
        }
        if !seen.insert(token.to_string()) {
            continue;
        }
        out.push(HarnessModel {
            id: token.to_string(),
            label: token.to_string(),
            supported_efforts: efforts.clone(),
            default_effort: Some("medium".to_string()),
        });
    }
    out
}

// ---- helpers ---------------------------------------------------------------

fn home_dir() -> Option<PathBuf> {
    if let Some(dirs) = directories::BaseDirs::new() {
        return Some(dirs.home_dir().to_path_buf());
    }
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_claude_versions_only() {
        let version = ClaudeVersion::parse("claude-opus-5-5").expect("a version");
        assert_eq!(version.id(), "claude-opus-5-5");
        assert_eq!(version.label(), "Opus 5.5");
        assert_eq!(
            ClaudeVersion::parse("claude-sonnet-5")
                .expect("major only")
                .label(),
            "Sonnet 5"
        );
        // A family raum has never heard of is a family all the same.
        assert_eq!(
            ClaudeVersion::parse("claude-fable-5-2")
                .expect("new family")
                .label(),
            "Fable 5.2"
        );
        let not_versions = [
            "claude-haiku-4-5-20251001", // dated build
            "claude-code-20250219",      // not a model
            "claude-desktop-3p",
            "claude-opus-4-6-v1",
            "claude-fable-5-mythos-5",
            "claude-opus-4-",
            "claude-opus",
            "claude-",
            "claude-5-5",
        ];
        for id in not_versions {
            assert!(
                ClaudeVersion::parse(id).is_none(),
                "expected to reject {id}"
            );
        }
    }

    #[test]
    fn counts_ids_once_across_chunks() {
        let mut counts = std::collections::HashMap::new();
        let blob =
            b"x\0claude-opus-5-5[1m]\0claude-opus-5-5\0claude-opus-4(?!-\\d)\0claude-sonnet-5";
        count_claude_ids(blob, 0, true, &mut counts);
        assert_eq!(
            counts.get("claude-opus-5-5"),
            Some(&2),
            "the [1m] form counts as its version"
        );
        assert_eq!(counts.get("claude-opus-4"), Some(&1));
        assert_eq!(
            counts.get("claude-sonnet-5"),
            Some(&1),
            "an id at the very end"
        );

        // An id cut by the end of a chunk waits for the next one, where the
        // carried bytes complete it; one that ended earlier is not recounted.
        let mut counts = std::collections::HashMap::new();
        count_claude_ids(b"claude-haiku-5-5 claude-opus-5", 0, false, &mut counts);
        assert_eq!(counts.get("claude-opus-5"), None);
        count_claude_ids(b"claude-haiku-5-5 claude-opus-5-5 ", 30, false, &mut counts);
        assert_eq!(counts.get("claude-haiku-5-5"), Some(&1));
        assert_eq!(counts.get("claude-opus-5-5"), Some(&1));
        assert_eq!(counts.get("claude-opus-5"), None);
    }

    #[test]
    fn offers_the_newest_versions_of_each_family_by_name() {
        let counts: std::collections::HashMap<String, usize> = [
            ("claude-opus-5-5", 74),
            ("claude-opus-5", 71),
            ("claude-opus-4-8", 60),
            ("claude-sonnet-5-5", 41),
            ("claude-haiku-4-5", 33),
            ("claude-haiku-9-9", 1), // looks like an id, occurs once
            ("claude-fable-5-2", 41),
            ("claude-mythos-5-2", 13),
            ("claude-nova-1", 9), // a family of some later release
        ]
        .into_iter()
        .map(|(id, count)| (id.to_string(), count))
        .collect();
        let models = claude_models_from(&counts);
        let labels: Vec<&str> = models.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Fable 5.2",
                "Opus 5.5",
                "Opus 5",
                "Sonnet 5.5",
                "Haiku 4.5",
                "Nova 1",
                "Mythos 5.2"
            ]
        );
        assert_eq!(models[1].id, "claude-opus-5-5");
        assert_eq!(models[1].supported_efforts.len(), CLAUDE_EFFORTS.len());
        assert!(claude_models_from(&std::collections::HashMap::new()).is_empty());
    }

    #[test]
    fn claude_curated_has_three_aliases() {
        let m = claude_curated();
        let ids: Vec<&str> = m.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ids, ["opus", "sonnet", "haiku"]);
        for entry in &m {
            assert_eq!(entry.supported_efforts.len(), CLAUDE_EFFORTS.len());
        }
    }

    #[test]
    fn parses_codex_cache_fixture() {
        // Minimal slice of the real ~/.codex/models_cache.json.
        let json = r#"{
          "fetched_at": "2026-04-15T18:10:47.455013Z",
          "models": [
            {
              "slug": "gpt-5.4",
              "display_name": "gpt-5.4",
              "default_reasoning_level": "medium",
              "supported_reasoning_levels": [
                {"effort": "low", "description": "fast"},
                {"effort": "medium", "description": "balanced"},
                {"effort": "high", "description": "deep"},
                {"effort": "xhigh", "description": "xtra"}
              ],
              "visibility": "list",
              "priority": 1
            },
            {
              "slug": "gpt-internal",
              "visibility": "hidden",
              "priority": 0
            },
            {
              "slug": "gpt-5.3-codex",
              "supported_reasoning_levels": [{"effort": "medium", "description": ""}],
              "visibility": "list",
              "priority": 2
            }
          ]
        }"#;
        let cache: CodexCache = serde_json::from_str(json).expect("parses");
        let entries: Vec<HarnessModel> = cache
            .models
            .into_iter()
            .filter(|m| m.visibility.as_deref() == Some("list"))
            .map(|m| {
                let supported_efforts: Vec<String> = m
                    .supported_reasoning_levels
                    .into_iter()
                    .map(|e| e.effort)
                    .collect();
                HarnessModel {
                    id: m.slug.clone(),
                    label: m.display_name.unwrap_or(m.slug),
                    supported_efforts,
                    default_effort: m.default_reasoning_level,
                }
            })
            .collect();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "gpt-5.4");
        assert_eq!(entries[0].supported_efforts.len(), 4);
        assert_eq!(entries[0].default_effort.as_deref(), Some("medium"));
        assert_eq!(entries[1].id, "gpt-5.3-codex");
    }

    #[test]
    fn parses_opencode_models_output() {
        let stdout = "opencode/big-pickle\nopencode/gpt-5-nano    $0.10\ngithub-copilot/claude-opus-4.7\nheader-without-slash\n";
        let m = parse_opencode_models(stdout);
        let ids: Vec<&str> = m.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "opencode/big-pickle",
                "opencode/gpt-5-nano",
                "github-copilot/claude-opus-4.7"
            ]
        );
        // Every OpenCode entry now carries a uniform effort set so the
        // picker can offer reasoning levels for any provider.
        assert!(
            m.iter()
                .all(|x| x.supported_efforts == OPENCODE_EFFORTS.map(String::from)),
        );
        assert!(
            m.iter()
                .all(|x| x.default_effort.as_deref() == Some("medium")),
        );
    }

    #[test]
    fn opencode_dedupes_repeated_lines() {
        let stdout = "opencode/x\nopencode/x\nopencode/y\n";
        let m = parse_opencode_models(stdout);
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn opencode_fallback_is_non_empty_and_includes_github_copilot() {
        let m = opencode_fallback();
        assert!(
            !m.is_empty(),
            "fallback must always have at least one entry"
        );
        assert!(
            m.iter().any(|x| x.id.starts_with("github-copilot/")),
            "fallback should include common github-copilot slugs",
        );
        for entry in &m {
            assert!(
                entry.id.contains('/'),
                "every fallback id must be a provider/model slug, got {}",
                entry.id,
            );
            assert_eq!(
                entry.supported_efforts.len(),
                OPENCODE_EFFORTS.len(),
                "fallback entry {} should expose the full effort set",
                entry.id,
            );
            assert_eq!(entry.default_effort.as_deref(), Some("medium"));
        }
    }

    #[tokio::test]
    async fn shell_kind_returns_empty() {
        let m = list_models(AgentKind::Shell).await;
        assert!(m.is_empty());
    }
}
