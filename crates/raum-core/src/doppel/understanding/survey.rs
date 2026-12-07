//! What raum reads first, before any model runs (plan 25 §3.6): the
//! survey. One `git ls-files -s` gives every tracked path and its blob id;
//! fixed rules ([`MATERIAL`]) pick each stage's files, fixed words
//! ([`MARKERS`]) say where a file names a stage's slot or a provider, and a
//! few entries need no model at all ([`Survey::code_entries`]). Every line
//! kept is redacted, numbered with the file's own line number, and has
//! variable values blanked, so a model can cite it and code can check the
//! citation ([`verify`]).
//!
//! Blocking, over a root path; it runs on a blocking thread.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use sha2::{Digest, Sha256};

use super::{Cite, EntryDraft, LifeStage, Marker, parse_slot};
use crate::doppel::hydrate::{
    blank_env_lines, collect_manifests, depth, extension, file_name, is_config_file, is_docs_page,
    is_env_template, read_project_file, read_project_prefix, root_doc_rank,
};
use crate::doppel::knowledge::INFRA_FILES;
use crate::doppel::secrets::{is_secret_path, redact_text};

/// Files read per study.
pub const MAX_SURVEY_FILES: usize = 400;
/// Bytes read per study.
pub const MAX_SURVEY_BYTES: usize = 8 * 1024 * 1024;
/// A file shorter than this is kept whole.
const WHOLE_UNDER_LINES: usize = 120;
/// Lines kept on each side of a marker in a longer file.
const WINDOW: u32 = 8;
/// Marker windows per file.
const WINDOWS_PER_FILE: usize = 3;
/// The head kept of a longer file without markers.
const HEAD_LINES: usize = 40;
/// Files one path rule may add (a directory such as `infra/`).
const FILES_PER_RULE: usize = 30;
/// Docs under `docs/` read for the product stage.
const DOC_PAGES: usize = 12;
/// Markers kept per file.
const MARKERS_PER_FILE: usize = 12;
/// What a doc's outline may hold.
const ROOT_DOC_CHARS: usize = 8_000;
const DOC_CHARS: usize = 4_000;
/// Lines kept of a section's opening paragraph in an outline.
const OUTLINE_PARAGRAPH_LINES: usize = 6;
/// A quote in a cite.
const MIN_QUOTE: usize = 3;
const MAX_QUOTE: usize = 120;
/// How far a cited line may be from where the quote is.
const QUOTE_SLACK: u32 = 3;
/// Bytes read of a lockfile or CI file for a code entry's cite.
const HEAD_BYTES: u64 = 4 * 1024;
/// Generated or vendored trees nobody wrote.
const SKIP: &[&str] = &["node_modules/", "vendor/", "third_party/", "target/"];

/// What the survey found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Survey {
    pub tracked: Vec<String>,
    /// Path → blob id.
    pub blobs: BTreeMap<String, String>,
    /// Per stage, in rule order.
    pub material: BTreeMap<LifeStage, Vec<Material>>,
    pub markers: BTreeMap<LifeStage, Vec<Marker>>,
    /// Per stage: eight hex characters over its material's paths and blobs.
    pub digests: BTreeMap<LifeStage, String>,
    /// Entries code can write without a model.
    pub code_entries: Vec<EntryDraft>,
    /// Stages with material the caps left unread.
    pub unread: BTreeSet<LifeStage>,
    /// Files and bytes read.
    pub files_read: usize,
    pub bytes_read: usize,
}

/// One file as a stage's material: numbered, redacted lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Material {
    pub path: String,
    pub lines: Vec<(u32, String)>,
    /// Every line of the file is here.
    pub whole: bool,
}

/// The path rules per stage, in reading order (plan 25 §3.6), after the
/// fixed picks (root docs and `docs/` pages, manifests, [`INFRA_FILES`],
/// env templates).
/// A pattern is an exact name (at most two directories deep), a directory
/// prefix (`infra/`), a `*` pattern on the name (`*.bicep`, `README*`) or,
/// with a `/` inside, on the whole path. A leading `/` means at the root.
pub const MATERIAL: &[(LifeStage, &[&str])] = &[
    (
        LifeStage::Product,
        &["/package.json", "/Cargo.toml", "/pyproject.toml"],
    ),
    (
        LifeStage::Stack,
        &[
            "docker-compose*.yml",
            "docker-compose*.yaml",
            "compose.yml",
            "compose.yaml",
            "tsconfig.json",
            "*.csproj",
            "*.sln",
        ],
    ),
    (
        LifeStage::Build,
        &[
            "Taskfile.yml",
            "Taskfile.yaml",
            "Makefile",
            "justfile",
            "package.json",
            "turbo.json",
            "nx.json",
            "build.gradle*",
            "pom.xml",
            "rust-toolchain*",
            "/.tool-versions",
            "/.nvmrc",
        ],
    ),
    (
        LifeStage::Workflow,
        &[
            ".github/workflows/",
            "/.gitlab-ci.yml",
            "/azure-pipelines*.yml",
            ".circleci/",
            "/bitbucket-pipelines.yml",
            "/CODEOWNERS",
            ".github/CODEOWNERS",
            ".github/pull_request_template.md",
            "/CONTRIBUTING*",
            "/prek.toml",
            "/.pre-commit-config.yaml",
            "/lefthook.yml",
            ".husky/",
        ],
    ),
    (
        LifeStage::Release,
        &[
            "/release-plz.toml",
            "/release-please-config.json",
            "/.releaserc*",
            "/.goreleaser.y*ml",
            "/cliff.toml",
            "/CHANGELOG*",
            ".changeset/",
        ],
    ),
    (
        LifeStage::Deploy,
        &[
            "*.bicep",
            "*.tf",
            "azure.yaml",
            "azuredeploy.json",
            "*.parameters.json",
            "Chart.yaml",
            "skaffold.yaml",
            "kustomization.yaml",
            "staticwebapp.config.json",
            "cloudbuild.yaml",
            "apprunner.yaml",
            "cdk.json",
            "template.yaml",
        ],
    ),
    (
        LifeStage::Observe,
        &[
            "appsettings*.json",
            "applicationinsights.json",
            "host.json",
            "otel*.yml",
            "otel*.yaml",
            "prometheus*.yml",
            "prometheus*.yaml",
            "alertmanager*.yml",
            "alertmanager*.yaml",
            "grafana/",
            "sentry.*.config.*",
            "instrumentation.*",
            "newrelic.*",
            "datadog.yaml",
        ],
    ),
    (
        LifeStage::Dependencies,
        &[
            ".github/dependabot.yml",
            ".github/dependabot.yaml",
            "/renovate.json*",
            "/.renovaterc*",
            "/deny.toml",
            "/audit-ci.json",
            "/.snyk",
        ],
    ),
    (
        LifeStage::Security,
        &[
            "/SECURITY.md",
            "/.gitleaks.toml",
            ".github/workflows/*codeql*",
        ],
    ),
];

/// A word that marks a slot, and maybe a provider, in the files of some
/// stages.
#[derive(Debug)]
pub struct MarkerRule {
    pub stage: LifeStage,
    pub slot: &'static str,
    pub provider: Option<&'static str>,
    /// Matched case-insensitively within a line.
    pub words: &'static [&'static str],
    /// The stages whose files are searched.
    pub scan: &'static [LifeStage],
}

use LifeStage as L;

const fn marker(
    stage: LifeStage,
    slot: &'static str,
    provider: Option<&'static str>,
    words: &'static [&'static str],
    scan: &'static [LifeStage],
) -> MarkerRule {
    MarkerRule {
        stage,
        slot,
        provider,
        words,
        scan,
    }
}

const DEPLOY_FILES: &[LifeStage] = &[L::Deploy];
const WATCH_FILES: &[LifeStage] = &[L::Observe, L::Deploy];

/// The content markers (plan 25 §3.6).
pub const MARKERS: &[MarkerRule] = &[
    marker(
        L::Stack,
        "data",
        None,
        &[
            "postgres",
            "mysql",
            "redis",
            "mongodb",
            "sqlite",
            "cosmos",
            "dynamodb",
            "prisma",
            "sqlx",
            "EntityFrameworkCore",
        ],
        &[L::Stack],
    ),
    marker(
        L::Release,
        "process",
        None,
        &[
            "softprops/action-gh-release",
            "release-plz",
            "semantic-release",
            "npm publish",
            "cargo publish",
            "goreleaser",
            "tags:",
        ],
        &[L::Workflow, L::Release],
    ),
    marker(
        L::Deploy,
        "targets",
        Some("azure_web_app"),
        &[
            "azure/webapps-deploy",
            "Microsoft.Web/sites",
            "azurerm_linux_web_app",
            "azurerm_windows_web_app",
        ],
        DEPLOY_FILES,
    ),
    marker(
        L::Deploy,
        "targets",
        Some("azure_functions"),
        &["azure/functions-action"],
        DEPLOY_FILES,
    ),
    marker(
        L::Deploy,
        "targets",
        Some("azure_container_app"),
        &["Microsoft.App/containerApps", "az containerapp"],
        DEPLOY_FILES,
    ),
    marker(
        L::Deploy,
        "targets",
        Some("fly"),
        &["superfly/flyctl-actions", "flyctl deploy"],
        DEPLOY_FILES,
    ),
    marker(
        L::Deploy,
        "targets",
        Some("kubernetes"),
        &["kubectl apply", "helm upgrade"],
        DEPLOY_FILES,
    ),
    marker(
        L::Deploy,
        "targets",
        Some("cloudflare_workers"),
        &["wrangler deploy"],
        DEPLOY_FILES,
    ),
    marker(
        L::Deploy,
        "targets",
        Some("cloud_run"),
        &["gcloud run deploy"],
        DEPLOY_FILES,
    ),
    marker(
        L::Deploy,
        "registry",
        Some("acr"),
        &[".azurecr.io"],
        DEPLOY_FILES,
    ),
    marker(
        L::Deploy,
        "registry",
        Some("ghcr"),
        &["ghcr.io"],
        DEPLOY_FILES,
    ),
    marker(
        L::Observe,
        "monitoring",
        Some("app_insights"),
        &[
            "ApplicationInsights",
            "APPLICATIONINSIGHTS_CONNECTION_STRING",
            "Microsoft.Insights/components",
            "azurerm_application_insights",
            "monitor-opentelemetry",
        ],
        WATCH_FILES,
    ),
    marker(
        L::Observe,
        "logs",
        Some("log_analytics"),
        &[
            "Microsoft.OperationalInsights/workspaces",
            "azurerm_log_analytics_workspace",
        ],
        WATCH_FILES,
    ),
    marker(
        L::Observe,
        "monitoring",
        Some("sentry"),
        &["@sentry/", "sentry-sdk", "sentry_sdk"],
        &[L::Observe, L::Deploy, L::Stack, L::Build],
    ),
    marker(
        L::Observe,
        "monitoring",
        Some("datadog"),
        &["dd-trace", "datadog"],
        WATCH_FILES,
    ),
    marker(
        L::Observe,
        "monitoring",
        Some("new_relic"),
        &["newrelic"],
        WATCH_FILES,
    ),
    marker(
        L::Observe,
        "alerts",
        None,
        &["metricAlerts", "scheduledQueryRules", "azurerm_monitor_"],
        WATCH_FILES,
    ),
    marker(
        L::Security,
        "secrets",
        Some("key_vault"),
        &[
            "Microsoft.KeyVault/vaults",
            "azurerm_key_vault",
            "azure/get-keyvault-secrets",
        ],
        &[L::Security, L::Deploy],
    ),
    // `secrets.X` in a workflow; GITHUB_TOKEN is every workflow's.
    marker(
        L::Security,
        "secrets",
        Some("github_secrets"),
        &[SECRETS_WORD],
        &[L::Workflow],
    ),
];

const SECRETS_WORD: &str = "secrets.";
static SECRET_REF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bsecrets\.([A-Za-z_][A-Za-z0-9_]{0,63})\b").expect("secret reference pattern")
});

/// One line of `git ls-files -s`: `<mode> <blob> <stage>\t<path>`. A path
/// git quoted (control characters, `"` or `\` in it) is unquoted.
pub fn parse_ls_files_stage(out: &str) -> Vec<(String, String)> {
    out.lines()
        .filter_map(|line| {
            let (head, path) = line.split_once('\t')?;
            let mut fields = head.split_whitespace();
            let _mode = fields.next()?;
            let blob = fields.next()?;
            let path = unquote(path)?;
            (!path.is_empty()).then(|| (path, blob.to_string()))
        })
        .collect()
}

/// Undo git's C-style path quoting.
fn unquote(path: &str) -> Option<String> {
    let Some(inner) = path.strip_prefix('"').and_then(|p| p.strip_suffix('"')) else {
        return Some(path.to_string());
    };
    let mut bytes = Vec::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buf = [0; 4];
            bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        match chars.next()? {
            'n' => bytes.push(b'\n'),
            't' => bytes.push(b'\t'),
            'r' => bytes.push(b'\r'),
            'a' => bytes.push(7),
            'b' => bytes.push(8),
            'f' => bytes.push(12),
            'v' => bytes.push(11),
            '"' => bytes.push(b'"'),
            '\\' => bytes.push(b'\\'),
            d @ '0'..='7' => {
                let mut n = d.to_digit(8)?;
                for _ in 0..2 {
                    let next = chars.next()?.to_digit(8)?;
                    n = n * 8 + next;
                }
                bytes.push(u8::try_from(n).ok()?);
            }
            _ => return None,
        }
    }
    String::from_utf8(bytes).ok()
}

/// `*` matches any run of characters; everything else literally, ignoring
/// case.
fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (
        pattern.to_lowercase().chars().collect(),
        text.to_lowercase().chars().collect(),
    );
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// Whether `rel` matches a rule pattern.
fn matches(pattern: &str, rel: &str) -> bool {
    if let Some(at_root) = pattern.strip_prefix('/') {
        return !rel.contains('/') && glob(at_root, rel);
    }
    if let Some(dir) = pattern.strip_suffix('/') {
        return rel
            .to_lowercase()
            .starts_with(&format!("{}/", dir.to_lowercase()));
    }
    if pattern.contains('/') {
        return glob(pattern, rel);
    }
    depth(rel) <= 2 && glob(pattern, rel.rsplit('/').next().unwrap_or(rel))
}

/// The paths of each stage, in rule order, at most [`FILES_PER_RULE`] a
/// pattern.
fn stage_paths(tracked: &[String]) -> Vec<(LifeStage, String)> {
    let mut out: Vec<(LifeStage, String)> = Vec::new();
    let mut push = |stage: LifeStage, paths: Vec<&String>| {
        for rel in paths {
            if !out.iter().any(|(s, p)| *s == stage && p == rel) {
                out.push((stage, rel.clone()));
            }
        }
    };
    for stage in LifeStage::ALL {
        // The fixed picks first.
        match stage {
            LifeStage::Product => {
                let mut docs: Vec<(usize, &String)> = tracked
                    .iter()
                    .filter_map(|rel| Some((root_doc_rank(rel)?, rel)))
                    .collect();
                docs.sort();
                push(stage, docs.into_iter().map(|(_, rel)| rel).collect());
                let pages: Vec<&String> = tracked.iter().filter(|rel| is_docs_page(rel)).collect();
                push(stage, by_depth(pages).into_iter().take(DOC_PAGES).collect());
            }
            LifeStage::Stack | LifeStage::Dependencies => {
                let manifests = collect_manifests(tracked);
                push(
                    stage,
                    tracked
                        .iter()
                        .filter(|rel| manifests.contains(rel))
                        .collect(),
                );
            }
            LifeStage::Deploy => {
                for entry in INFRA_FILES {
                    let paths: Vec<&String> = tracked
                        .iter()
                        .filter(|rel| match entry.strip_suffix('/') {
                            Some(dir) => {
                                rel.starts_with(&format!("{dir}/"))
                                    && (is_config_file(rel)
                                        || extension(&file_name(rel)) == "bicep")
                            }
                            None => rel.as_str() == *entry,
                        })
                        .collect();
                    push(
                        stage,
                        by_depth(paths).into_iter().take(FILES_PER_RULE).collect(),
                    );
                }
            }
            LifeStage::Security => {
                let templates: Vec<&String> = tracked
                    .iter()
                    .filter(|rel| depth(rel) <= 2 && is_env_template(&file_name(rel)))
                    .collect();
                push(stage, by_depth(templates));
            }
            _ => {}
        }
        let rules = MATERIAL
            .iter()
            .filter(|(s, _)| *s == stage)
            .flat_map(|(_, patterns)| patterns.iter());
        for pattern in rules {
            let paths: Vec<&String> = tracked.iter().filter(|rel| matches(pattern, rel)).collect();
            push(
                stage,
                by_depth(paths).into_iter().take(FILES_PER_RULE).collect(),
            );
        }
    }
    out
}

/// Shallow first, then by name.
fn by_depth(mut paths: Vec<&String>) -> Vec<&String> {
    paths.sort_by_key(|rel| (depth(rel), rel.to_ascii_lowercase()));
    paths
}

/// Prose, kept as an outline when long.
fn is_doc(rel: &str) -> bool {
    matches!(
        extension(&file_name(rel)),
        "md" | "markdown" | "mdx" | "rst" | "txt"
    )
}

/// A file's lines as the survey keeps them: redacted, values blanked
/// (configuration), and still one per line of the file. `None` when it must
/// not be shown at all (a private key block, a Kubernetes Secret).
fn clean_lines(rel: &str, text: &str) -> Option<Vec<String>> {
    if text.lines().any(|line| {
        line.trim()
            .trim_start_matches("- ")
            .replace(['"', '\''], "")
            .eq_ignore_ascii_case("kind: Secret")
    }) {
        return None;
    }
    let redacted = redact_text(text);
    // A redaction that spans lines (a private key) would move every line
    // after it: such a file is not shown.
    if redacted.lines().count() != text.lines().count() {
        return None;
    }
    if is_doc(rel) {
        return Some(redacted.lines().map(str::to_string).collect());
    }
    Some(blank_env_lines(&redacted))
}

/// A Markdown file's outline with its own line numbers, as
/// [`clip_markdown`](crate::doppel::hydrate::clip_markdown) outlines it:
/// every heading and the opening paragraph under it (and the block it
/// introduces when it ends in a colon), within `max` characters.
fn outline(lines: &[String], max: usize) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let mut used = 0;
    let mut taking = true;
    let mut taken = 0;
    let mut fenced = false;
    for (i, line) in lines.iter().enumerate() {
        let n = u32::try_from(i + 1).unwrap_or(u32::MAX);
        let trimmed = line.trim();
        let fence = trimmed.starts_with("```") || trimmed.starts_with("~~~");
        let heading =
            !fenced && trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ');
        let keep = if heading {
            taking = true;
            taken = 0;
            true
        } else if fence {
            fenced = !fenced;
            let keep = taking;
            // A closed code block ends the opening text.
            taking = taking && fenced;
            keep
        } else if trimmed.is_empty() {
            if !fenced && taken > 0 {
                let last = out.last().map_or("", |(_, l): &(u32, String)| l.trim_end());
                if !last.ends_with(':') {
                    taking = false;
                }
            }
            false
        } else if taking && (fenced || taken < OUTLINE_PARAGRAPH_LINES) {
            taken += 1;
            true
        } else {
            false
        };
        if !keep {
            continue;
        }
        let cost = line.chars().count() + 8;
        if used + cost > max {
            break;
        }
        used += cost;
        out.push((n, line.clone()));
    }
    out
}

/// Line numbers of `lines` within `WINDOW` of each of `centres` (at most
/// [`WINDOWS_PER_FILE`]) and the head of the file.
fn windows(lines: &[String], centres: &[u32], head: usize) -> Vec<(u32, String)> {
    let mut keep: BTreeSet<u32> = (1..=u32::try_from(head.min(lines.len())).unwrap_or(0)).collect();
    let mut centres: Vec<u32> = centres.to_vec();
    centres.sort_unstable();
    centres.dedup();
    for c in centres.into_iter().take(WINDOWS_PER_FILE) {
        let from = c.saturating_sub(WINDOW).max(1);
        let to = (c + WINDOW).min(u32::try_from(lines.len()).unwrap_or(u32::MAX));
        keep.extend(from..=to);
    }
    keep.into_iter()
        .filter_map(|n| Some((n, lines.get(n as usize - 1)?.clone())))
        .collect()
}

/// The markers in one file's lines, for the stages it is material of.
fn find_markers(
    rel: &str,
    lines: &[String],
    stages: &BTreeSet<LifeStage>,
) -> Vec<(LifeStage, Marker)> {
    let mut out = Vec::new();
    for rule in MARKERS
        .iter()
        .filter(|r| r.scan.iter().any(|s| stages.contains(s)))
    {
        // Workflow references to secrets only in workflow files.
        if rule.words == [SECRETS_WORD] && !rel.starts_with(".github/workflows/") {
            continue;
        }
        for (i, line) in lines.iter().enumerate() {
            let lower = line.to_lowercase();
            let Some(word) = rule.words.iter().find(|w| {
                if **w == SECRETS_WORD {
                    SECRET_REF
                        .captures_iter(line)
                        .any(|c| &c[1] != "GITHUB_TOKEN")
                } else {
                    lower.contains(&w.to_lowercase())
                }
            }) else {
                continue;
            };
            out.push((
                rule.stage,
                Marker {
                    path: rel.to_string(),
                    line: u32::try_from(i + 1).unwrap_or(u32::MAX),
                    word,
                    provider: rule.provider,
                    slot: rule.slot,
                },
            ));
            if out.len() >= MARKERS_PER_FILE {
                return out;
            }
            // One marker per rule and file is enough to point at it.
            break;
        }
    }
    out
}

fn sha8(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .take(4)
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Survey the project at `root` from the output of
/// `git -c core.quotePath=false ls-files -s`.
pub fn survey(root: &Path, ls_files_stage: &str) -> Survey {
    let listed: Vec<(String, String)> = parse_ls_files_stage(ls_files_stage)
        .into_iter()
        .filter(|(rel, _)| {
            !SKIP
                .iter()
                .any(|s| rel.starts_with(s) || rel.contains(&format!("/{s}")))
        })
        .collect();
    let tracked: Vec<String> = listed.iter().map(|(p, _)| p.clone()).collect();
    let blobs: BTreeMap<String, String> = listed.into_iter().collect();
    let wanted = stage_paths(&tracked);

    // Read each file once, in rule order, within the caps.
    let mut order: Vec<&String> = Vec::new();
    let mut stages_of: BTreeMap<&String, BTreeSet<LifeStage>> = BTreeMap::new();
    for (stage, rel) in &wanted {
        if !stages_of.contains_key(rel) {
            order.push(rel);
        }
        stages_of.entry(rel).or_default().insert(*stage);
    }
    let mut survey = Survey {
        tracked: tracked.clone(),
        blobs: blobs.clone(),
        ..Survey::default()
    };
    // Cleaned lines to show, and the file's own lines to find markers in:
    // a marker records only its fixed word, so a line redaction hid (a
    // resource type long enough to look like a key) still points the way.
    let mut read: BTreeMap<&String, Vec<String>> = BTreeMap::new();
    let mut raw: BTreeMap<&String, Vec<String>> = BTreeMap::new();
    for rel in order {
        if is_secret_path(Path::new(rel.as_str())) {
            continue;
        }
        if survey.files_read >= MAX_SURVEY_FILES || survey.bytes_read >= MAX_SURVEY_BYTES {
            survey.unread.extend(stages_of[rel].iter().copied());
            continue;
        }
        let Some(bytes) = read_project_file(root, Path::new(rel.as_str())) else {
            continue;
        };
        if survey.bytes_read + bytes.len() > MAX_SURVEY_BYTES {
            survey.unread.extend(stages_of[rel].iter().copied());
            continue;
        }
        survey.files_read += 1;
        survey.bytes_read += bytes.len();
        let text = String::from_utf8_lossy(&bytes);
        if let Some(lines) = clean_lines(rel, &text) {
            read.insert(rel, lines);
            raw.insert(rel, text.lines().map(str::to_string).collect());
        }
    }

    // Markers, and the files they make material of their stage.
    let mut material_paths: BTreeMap<LifeStage, Vec<&String>> = BTreeMap::new();
    for (stage, rel) in &wanted {
        if read.contains_key(rel) {
            material_paths.entry(*stage).or_default().push(rel);
        }
    }
    let mut centres: BTreeMap<(&String, LifeStage), Vec<u32>> = BTreeMap::new();
    for (rel, lines) in &raw {
        for (stage, m) in find_markers(rel, lines, &stages_of[rel]) {
            centres.entry((rel, stage)).or_default().push(m.line);
            let paths = material_paths.entry(stage).or_default();
            if !paths.contains(rel) {
                paths.push(rel);
            }
            survey.markers.entry(stage).or_default().push(m);
        }
    }

    for (stage, paths) in material_paths {
        let mut digest = String::new();
        let mut kept = Vec::new();
        for rel in paths {
            let lines = &read[rel];
            let _ = writeln!(
                digest,
                "{rel}\0{}",
                blobs.get(rel).map_or("", String::as_str)
            );
            // A doc is whole when it fits its share, as today's readers
            // keep it; any other file when it is short.
            let doc_max = is_doc(rel).then_some(if rel.contains('/') {
                DOC_CHARS
            } else {
                ROOT_DOC_CHARS
            });
            let whole = match doc_max {
                Some(max) => lines.iter().map(|l| l.chars().count() + 1).sum::<usize>() <= max,
                None => lines.len() < WHOLE_UNDER_LINES,
            };
            let numbered = if whole {
                lines
                    .iter()
                    .enumerate()
                    .map(|(i, l)| (u32::try_from(i + 1).unwrap_or(u32::MAX), l.clone()))
                    .collect()
            } else if let Some(max) = doc_max {
                outline(lines, max)
            } else {
                // This stage's markers first, then any other in the file.
                let mut at: Vec<u32> = centres.get(&(rel, stage)).cloned().unwrap_or_default();
                for ((path, other), lines) in &centres {
                    if *path == rel && *other != stage {
                        at.extend(lines);
                    }
                }
                windows(lines, &at, HEAD_LINES)
            };
            kept.push(Material {
                path: rel.clone(),
                lines: numbered,
                whole,
            });
        }
        survey.digests.insert(stage, sha8(&digest));
        survey.material.insert(stage, kept);
    }
    survey.code_entries = code_entries(root, &tracked, &blobs);
    survey
}

/// Outside git: the files at the root and in the directories hydration
/// looks at, as a listing without blob ids (`-`), so the survey reads them
/// all the same. The freshness check, which needs blob ids, does not run on
/// it.
pub fn listing_without_git(root: &Path) -> String {
    crate::doppel::hydrate::fallback_tracked(root)
        .into_iter()
        .fold(String::new(), |mut out, path| {
            let _ = writeln!(out, "100644 {NO_BLOB} 0\t{path}");
            out
        })
}

/// The blob id of a file listed without git.
pub const NO_BLOB: &str = "-";

/// A file's lines now, as the survey keeps them (redacted, values blanked,
/// one per line of the file): what the freshness check looks for a moved
/// quote in. `None` for a file that cannot or must not be read.
pub fn current_lines(root: &Path, rel: &str) -> Option<Vec<String>> {
    if is_secret_path(Path::new(rel)) {
        return None;
    }
    let bytes = read_project_file(root, Path::new(rel))?;
    clean_lines(rel, &String::from_utf8_lossy(&bytes))
}

/// `  41| name: 'web-ai'` lines, `…` between windows, within `max_chars`.
pub fn excerpt(m: &Material, max_chars: usize) -> String {
    let mut out = String::new();
    let mut last: Option<u32> = None;
    for (n, line) in &m.lines {
        let mut row = String::new();
        if last.is_some_and(|l| *n > l + 1) {
            row.push_str("   …\n");
        }
        let _ = writeln!(row, "{n:>4}| {line}");
        if out.chars().count() + row.chars().count() > max_chars {
            out.push_str("   …\n");
            break;
        }
        out.push_str(&row);
        last = Some(*n);
    }
    out
}

/// The first line with text of a file, by number, and the file's head.
fn first_line(root: &Path, rel: &str) -> Option<(u32, String)> {
    let bytes = read_project_prefix(root, Path::new(rel), HEAD_BYTES)?;
    let text = String::from_utf8_lossy(&bytes);
    let lines = clean_lines(rel, &text)?;
    lines.iter().enumerate().find_map(|(i, l)| {
        let quote = l.split_whitespace().collect::<Vec<_>>().join(" ");
        (quote.chars().count() >= MIN_QUOTE).then(|| {
            let quote: String = quote.chars().take(MAX_QUOTE).collect();
            (u32::try_from(i + 1).unwrap_or(u32::MAX), quote)
        })
    })
}

fn file_cite(root: &Path, rel: &str, blob: Option<&String>) -> Option<Cite> {
    let (line, quote) = first_line(root, rel)?;
    Some(Cite::File {
        path: rel.to_string(),
        line,
        quote,
        blob: blob.cloned().unwrap_or_default(),
    })
}

/// "a, b, c and 2 more".
fn listed(names: &[String], max: usize) -> String {
    let shown = names
        .iter()
        .take(max)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > max {
        format!("{shown} and {} more", names.len() - max)
    } else {
        shown
    }
}

/// The language a manifest is for.
fn language(rel: &str, tracked: &[String]) -> Option<&'static str> {
    let name = file_name(rel);
    Some(match name.as_str() {
        "cargo.toml" => "Rust",
        "package.json" => {
            let dir = rel.rsplit_once('/').map_or("", |(d, _)| d);
            let ts = if dir.is_empty() {
                "tsconfig.json".to_string()
            } else {
                format!("{dir}/tsconfig.json")
            };
            if tracked.contains(&ts) {
                "TypeScript"
            } else {
                "JavaScript"
            }
        }
        "pyproject.toml" | "requirements.txt" => "Python",
        "go.mod" => "Go",
        "gemfile" => "Ruby",
        "pom.xml" | "build.gradle" | "build.gradle.kts" => "Java or Kotlin",
        "composer.json" => "PHP",
        "mix.exs" => "Elixir",
        "deno.json" => "TypeScript (Deno)",
        "pubspec.yaml" => "Dart",
        "package.swift" => "Swift",
        "cmakelists.txt" => "C or C++",
        _ if extension(&name) == "csproj" => "C#",
        _ => return None,
    })
}

/// Lockfiles and the package manager each one belongs to.
const LOCKFILES: &[(&str, &str)] = &[
    ("cargo.lock", "cargo"),
    ("package-lock.json", "npm"),
    ("bun.lock", "bun"),
    ("bun.lockb", "bun"),
    ("yarn.lock", "yarn"),
    ("pnpm-lock.yaml", "pnpm"),
    ("poetry.lock", "poetry"),
    ("uv.lock", "uv"),
    ("pipfile.lock", "pipenv"),
    ("go.sum", "Go modules"),
    ("gemfile.lock", "bundler"),
    ("composer.lock", "composer"),
    ("packages.lock.json", "NuGet"),
    ("mix.lock", "mix"),
    ("pubspec.lock", "pub"),
];

fn draft(kind: &str, text: String, cites: Vec<Cite>) -> Option<EntryDraft> {
    (!cites.is_empty()).then(|| EntryDraft {
        slot: parse_slot(kind).expect("a slot of SLOTS"),
        text,
        absent: false,
        cites,
        part: None,
    })
}

/// What code can note without a model: the languages from the manifests,
/// the package managers from the lockfiles, the CI files, and the bots that
/// keep dependencies up to date. Each cites the first line of its files.
fn code_entries(
    root: &Path,
    tracked: &[String],
    blobs: &BTreeMap<String, String>,
) -> Vec<EntryDraft> {
    let cite = |rel: &str| file_cite(root, rel, blobs.get(rel));
    let mut out = Vec::new();
    let shallow = |rel: &&String| depth(rel) <= 2 && !SKIP.iter().any(|s| rel.contains(s));

    // Languages.
    let mut by_language: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let mut manifests = collect_manifests(tracked);
    manifests.extend(
        tracked
            .iter()
            .filter(shallow)
            .filter(|rel| extension(&file_name(rel)) == "csproj")
            .cloned(),
    );
    let mut order: Vec<&'static str> = Vec::new();
    for rel in &manifests {
        if let Some(lang) = language(rel, tracked) {
            if !order.contains(&lang) {
                order.push(lang);
            }
            by_language.entry(lang).or_default().push(rel.clone());
        }
    }
    let text = order
        .iter()
        .map(|lang| format!("{lang} ({})", listed(&by_language[lang], 3)))
        .collect::<Vec<_>>()
        .join(", ");
    let cites = order
        .iter()
        .filter_map(|lang| cite(&by_language[lang][0]))
        .collect();
    out.extend(draft("stack.languages", text, cites));

    // Package managers.
    let mut ecosystems: Vec<(String, String)> = Vec::new();
    for rel in tracked.iter().filter(shallow) {
        let name = file_name(rel);
        if let Some((_, manager)) = LOCKFILES.iter().find(|(lock, _)| *lock == name) {
            ecosystems.push(((*manager).to_string(), rel.clone()));
        }
    }
    ecosystems.sort_by_key(|(_, rel)| (depth(rel), rel.clone()));
    let text = ecosystems
        .iter()
        .map(|(manager, rel)| format!("{manager} ({rel})"))
        .collect::<Vec<_>>();
    let cites = ecosystems.iter().filter_map(|(_, rel)| cite(rel)).collect();
    out.extend(draft("dependencies.ecosystems", listed(&text, 4), cites));

    // CI.
    let systems: &[(&str, &str)] = &[
        (".github/workflows/", "GitHub Actions"),
        (".gitlab-ci.yml", "GitLab CI"),
        ("azure-pipelines", "Azure Pipelines"),
        (".circleci/", "CircleCI"),
        ("bitbucket-pipelines.yml", "Bitbucket Pipelines"),
    ];
    let mut ci = Vec::new();
    let mut cites = Vec::new();
    for (prefix, system) in systems {
        let files: Vec<&String> = tracked
            .iter()
            .filter(|rel| rel.starts_with(prefix))
            .filter(|rel| matches!(extension(&file_name(rel)), "yml" | "yaml"))
            .collect();
        if files.is_empty() {
            continue;
        }
        let names: Vec<String> = files
            .iter()
            .map(|rel| rel.rsplit('/').next().unwrap_or(rel).to_string())
            .collect();
        ci.push(format!("{system}: {}", listed(&names, 6)));
        cites.extend(files.iter().take(2).filter_map(|rel| cite(rel)));
    }
    out.extend(draft("workflow.ci", ci.join("; "), cites));

    // Bots.
    let bots: &[(&str, &str)] = &[
        (".github/dependabot.yml", "Dependabot"),
        (".github/dependabot.yaml", "Dependabot"),
        ("renovate.json", "Renovate"),
        ("renovate.json5", "Renovate"),
        (".github/renovate.json", "Renovate"),
    ];
    let mut named = Vec::new();
    let mut cites = Vec::new();
    for (path, bot) in bots {
        if tracked.iter().any(|rel| rel == path) {
            named.push(format!("{bot} ({path})"));
            cites.extend(cite(path));
        }
    }
    out.extend(draft("dependencies.upkeep", named.join(", "), cites));

    out
}

/// What one pass was shown: the numbered lines of each file, the chats by
/// their number, and each file's blob.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown {
    pub files: BTreeMap<String, BTreeMap<u32, String>>,
    /// Chat number → (harness label, last written).
    pub chats: BTreeMap<u32, (String, u64)>,
    pub blobs: BTreeMap<String, String>,
}

impl Shown {
    /// Remember that `m` (or what of it fits) was shown.
    pub fn show(&mut self, m: &Material, blob: Option<&String>) {
        let lines = self.files.entry(m.path.clone()).or_default();
        for (n, line) in &m.lines {
            lines.insert(*n, line.clone());
        }
        if let Some(blob) = blob {
            self.blobs.insert(m.path.clone(), blob.clone());
        }
    }
}

/// A cite as a model writes it: `path:line "words"` or `chat N`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawCite {
    File {
        path: String,
        line: u32,
        quote: String,
    },
    Chat {
        n: u32,
    },
}

static FILE_CITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^`?(?P<path>[^\s:"`]+)`?:(?P<line>\d{1,7})\s+["“'](?P<quote>.*)["”']\s*$"#)
        .expect("file cite pattern")
});
static CHAT_CITE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^chat\s*#?(?P<n>\d{1,4})$").expect("chat cite pattern"));

/// Read one evidence string a model wrote.
pub fn parse_cite(text: &str) -> Option<RawCite> {
    let text = text.trim();
    if let Some(c) = CHAT_CITE.captures(text) {
        return Some(RawCite::Chat {
            n: c["n"].parse().ok()?,
        });
    }
    let c = FILE_CITE.captures(text)?;
    Some(RawCite::File {
        path: c["path"].to_string(),
        line: c["line"].parse().ok()?,
        quote: c["quote"].to_string(),
    })
}

fn normalise(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Check a cite against what this pass was shown (plan 25 §3.7). A file
/// cite counts only for a file shown, with a quote of 3 to 120 characters
/// that is on a shown line within three of the one cited; the line is then
/// where the quote is. A chat cite must name a chat shown. Anything else is
/// dropped.
pub fn verify(cite: &RawCite, shown: &Shown) -> Option<Cite> {
    match cite {
        RawCite::Chat { n } => {
            let (harness, at_ms) = shown.chats.get(n)?;
            Some(Cite::Chat {
                harness: harness.clone(),
                at_ms: *at_ms,
            })
        }
        RawCite::File { path, line, quote } => {
            let lines = shown.files.get(path)?;
            let quote = normalise(quote);
            let len = quote.chars().count();
            if !(MIN_QUOTE..=MAX_QUOTE).contains(&len) {
                return None;
            }
            let found = lines
                .range(line.saturating_sub(QUOTE_SLACK)..=line.saturating_add(QUOTE_SLACK))
                .filter(|(_, text)| normalise(text).contains(&quote))
                .min_by_key(|(n, _)| n.abs_diff(*line))
                .map(|(n, _)| *n)?;
            Some(Cite::File {
                path: path.clone(),
                line: found,
                quote,
                blob: shown.blobs.get(path).cloned().unwrap_or_default(),
            })
        }
    }
}

/// A scope value or a part's name counts only if it is written, as it is,
/// on a shown line within one of the cited line. Returns that line.
pub fn verify_value(value: &str, path: &str, line: u32, shown: &Shown) -> Option<u32> {
    if value.is_empty() {
        return None;
    }
    shown
        .files
        .get(path)?
        .range(line.saturating_sub(1)..=line.saturating_add(1))
        .find(|(_, text)| text.contains(value))
        .map(|(n, _)| *n)
}

#[cfg(test)]
mod tests;
