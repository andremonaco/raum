//! How doppel understands a project (C10, plan 25): nine fixed lifecycle
//! stages ([`LifeStage`]), a checklist of questions per stage ([`SLOTS`])
//! and the answers found so far ([`Entry`]). Every entry cites where it is
//! written (a file line, a chat, the developer's message) and says who
//! stands behind it ([`Origin`]). What a study said it could not find is
//! kept beside the entries ([`Unknown`]). It lives in the ledger JSON
//! ([`Ledger::understanding`](super::model::Ledger::understanding)), so it
//! needs no migration.
//!
//! Everything here is pure. Code checks what an entry cites and the names a
//! part gives; what is missing is what the study said it could not find,
//! plus every stage with nothing found at all ([`Understanding::gaps`]).
//! The developer's word stands: what they said, and what they called
//! wrong, are their own entries, shown to every study, and no other entry
//! replaces or sits beside one for the same part or the same question
//! (review 3 F3). Nothing elective starts before the first overview was
//! shown ([`Understanding::ready`]).
//!
//! The model is how the project works, not what is happening: it never
//! opens a duty, sets a commitment or ranks work. State comes from watches,
//! the inventory and checks.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::model::Refusal;
use super::origin::Origin;
use super::situation::{Change, DAY_MS, clean_label, clean_text, clip, hex6};

pub mod checks;
pub mod overview;
pub mod state;
pub mod study;
pub mod survey;
#[cfg(test)]
pub(crate) mod testkit;

pub use checks::{
    CheckAnswer, CheckItem, CheckKind, CheckOutcome, CheckQuestion, Lookup, PART_WRONG_PAUSED,
    StatusCheck, answer_checks, finish_lookup, leave_out, lookups_due, open_check_question,
    status_check, wanted_checks,
};
pub use overview::{
    OverviewContext, OverviewDue, OverviewInput, UnderstandingView, later_note, listed,
    overview_due, overview_text, prepare_overview, understanding_view,
};
pub use state::{
    NowLine, OperateSight, Sight, SightInput, SightStatus, StageSight, no_log_reader,
    not_watched_lines, stage_sights,
};
pub use study::StudyReport;

/// Entries kept per project.
pub const MAX_ENTRIES: usize = 160;
/// Entries kept per slot.
pub const MAX_PER_SLOT: usize = 4;
/// The longest an entry's sentence may be.
pub const MAX_ENTRY_CHARS: usize = 240;
/// An entry only chats say goes when the newest of them is this old.
pub const CHAT_ONLY_KEPT_MS: u64 = 120 * DAY_MS;
/// How often code checks whether the material of a stage changed.
pub const FRESHNESS_EVERY_MS: u64 = DAY_MS;
/// Later check questions come at most this often.
pub const UPDATE_QUESTION_GAP_MS: u64 = 7 * DAY_MS;
/// After this many failed studies in a row, an overview from the files
/// alone is shown.
pub const FAILED_STUDIES_BEFORE_FALLBACK: u8 = 3;
/// The most the "How this project works" block may take in a prompt.
pub const MODEL_PROMPT_CHARS: usize = 2_400;

/// Cites kept per entry.
const MAX_CITES: usize = 4;
/// A quote kept in a file cite.
const MAX_QUOTE_CHARS: usize = 120;
/// A path kept in a file cite.
const MAX_PATH_CHARS: usize = 200;
/// One entry in a stage line.
const MAX_PIECE_CHARS: usize = 160;
/// Entries shown per stage line before "(and n more)".
const PIECES_PER_STAGE: usize = 3;
/// What the prompt may say about what doppel cannot see.
const MAX_NOT_SEEN: usize = 5;

/// One of the nine lifecycle stages. Not [`super::model::Stage`], which
/// belongs to the watch registry.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum LifeStage {
    #[default]
    Product,
    Stack,
    Build,
    Workflow,
    Release,
    Deploy,
    Observe,
    Dependencies,
    Security,
}

impl LifeStage {
    pub const ALL: [Self; 9] = [
        Self::Product,
        Self::Stack,
        Self::Build,
        Self::Workflow,
        Self::Release,
        Self::Deploy,
        Self::Observe,
        Self::Dependencies,
        Self::Security,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Product => "product",
            Self::Stack => "stack",
            Self::Build => "build",
            Self::Workflow => "workflow",
            Self::Release => "release",
            Self::Deploy => "deploy",
            Self::Observe => "observe",
            Self::Dependencies => "dependencies",
            Self::Security => "security",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }

    /// The owner's words for it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Product => "What it is",
            Self::Stack => "Built with",
            Self::Build => "Building and testing",
            Self::Workflow => "How work flows",
            Self::Release => "Releases",
            Self::Deploy => "Where it runs",
            Self::Observe => "How it is watched",
            Self::Dependencies => "Dependencies",
            Self::Security => "Security",
        }
    }

    /// The operate stage of plan 60: where it runs and how it is watched.
    pub fn is_operate(self) -> bool {
        matches!(self, Self::Deploy | Self::Observe)
    }

    /// The owner's words for the stage when nothing was found for it ("I
    /// could not find where it runs").
    pub fn missing(self) -> &'static str {
        match self {
            Self::Product => "what it is",
            Self::Stack => "what it is built with",
            Self::Build => "how it is built and tested",
            Self::Workflow => "how work flows in it",
            Self::Release => "how it is released",
            Self::Deploy => "where it runs",
            Self::Observe => "how it is watched",
            Self::Dependencies => "how its dependencies are kept",
            Self::Security => "how its secrets are kept",
        }
    }
}

/// One question of the checklist about a stage.
#[derive(Debug, PartialEq, Eq)]
pub struct Slot {
    pub stage: LifeStage,
    pub key: &'static str,
    /// The model's wording, for the study prompt.
    pub asks: &'static str,
    /// The owner's wording ("how it is monitored").
    pub missing: &'static str,
    /// Its entries may name a running thing ([`Part`]).
    pub part: bool,
}

impl Slot {
    /// `stage.slot`.
    pub fn kind(&self) -> String {
        format!("{}.{}", self.stage.key(), self.key)
    }
}

const fn slot(
    stage: LifeStage,
    key: &'static str,
    asks: &'static str,
    missing: &'static str,
    part: bool,
) -> Slot {
    Slot {
        stage,
        key,
        asks,
        missing,
        part,
    }
}

use LifeStage as S;

/// Every slot, in stage order.
pub const SLOTS: &[Slot] = &[
    slot(
        S::Product,
        "what",
        "what the product is and what it does",
        "what it is",
        false,
    ),
    slot(
        S::Product,
        "users",
        "who uses it: end users, other developers, a team, or only the developer",
        "who uses it",
        false,
    ),
    slot(
        S::Stack,
        "languages",
        "the languages and main frameworks",
        "what it is built with",
        false,
    ),
    slot(
        S::Stack,
        "components",
        "its parts (apps, services, libraries, workers) and how they connect",
        "how its parts fit together",
        false,
    ),
    slot(
        S::Stack,
        "data",
        "the databases, caches and queues it uses",
        "where it keeps data",
        false,
    ),
    slot(
        S::Build,
        "build",
        "the exact command that builds it",
        "how to build it",
        false,
    ),
    slot(
        S::Build,
        "test",
        "the exact command that runs its tests",
        "how to test it",
        false,
    ),
    slot(
        S::Build,
        "run",
        "how to run it locally",
        "how to run it locally",
        false,
    ),
    slot(
        S::Workflow,
        "flow",
        "branches, reviews and how changes are merged",
        "how changes get merged",
        false,
    ),
    slot(
        S::Workflow,
        "ci",
        "the CI system and what it checks",
        "what its CI checks",
        false,
    ),
    slot(
        S::Workflow,
        "conventions",
        "rules the project insists on",
        "the rules it insists on",
        false,
    ),
    slot(
        S::Release,
        "versioning",
        "how versions are numbered and where the number is kept",
        "how it is versioned",
        false,
    ),
    slot(
        S::Release,
        "process",
        "how a release is made: tags, workflow, changelog",
        "how a release is made",
        false,
    ),
    slot(
        S::Release,
        "channels",
        "where releases are published (registry, store, download page)",
        "where releases go",
        false,
    ),
    slot(
        S::Deploy,
        "targets",
        "where it runs: platform and the names of its apps, services or clusters",
        "where it runs",
        true,
    ),
    slot(
        S::Deploy,
        "environments",
        "its environments and how they differ",
        "its environments",
        false,
    ),
    slot(
        S::Deploy,
        "pipeline",
        "how a change gets deployed: workflow or command",
        "how it gets deployed",
        false,
    ),
    slot(
        S::Deploy,
        "registry",
        "the container or package registry it is pushed to",
        "its registry",
        false,
    ),
    slot(
        S::Observe,
        "monitoring",
        "monitoring or error tracking it reports to",
        "how it is monitored",
        true,
    ),
    slot(
        S::Observe,
        "logs",
        "where its logs go",
        "where its logs go",
        true,
    ),
    slot(
        S::Observe,
        "alerts",
        "alerts and who gets them",
        "its alerts",
        false,
    ),
    slot(
        S::Dependencies,
        "ecosystems",
        "its package managers and lockfiles",
        "its package managers",
        false,
    ),
    slot(
        S::Dependencies,
        "upkeep",
        "how dependencies are kept up to date: bots, audits, policy",
        "how dependencies are kept up",
        false,
    ),
    slot(
        S::Security,
        "secrets",
        "where secrets are kept: secret stores and variable NAMES, never values",
        "how secrets are kept",
        false,
    ),
    slot(
        S::Security,
        "scanning",
        "code or dependency scanning",
        "how its code is scanned",
        false,
    ),
];

/// The slot `stage.slot` names.
pub fn parse_slot(kind: &str) -> Option<&'static Slot> {
    let (stage, key) = kind.trim().split_once('.')?;
    let stage = LifeStage::parse(stage)?;
    SLOTS.iter().find(|s| s.stage == stage && s.key == key)
}

/// The slots of one stage, in order.
pub fn stage_slots(stage: LifeStage) -> impl Iterator<Item = &'static Slot> {
    SLOTS.iter().filter(move |s| s.stage == stage)
}

/// A kind of running thing a part may name.
#[derive(Debug, PartialEq, Eq)]
pub struct Provider {
    pub key: &'static str,
    /// The slots (`stage.slot`) a part of this provider may sit in.
    pub slots: &'static [&'static str],
    pub label: &'static str,
    /// The only scope keys kept for it.
    pub scope: &'static [&'static str],
    /// The status check code builds for a part of it, exact.
    pub status: Option<StatusCheck>,
    /// The Azure resource type that finds a part's resource group by its
    /// name, when the files do not give it (the check question asks to
    /// look it up first).
    pub lookup: Option<&'static str>,
}

impl Provider {
    pub fn fits(&self, slot: &Slot) -> bool {
        let kind = slot.kind();
        self.slots.contains(&kind.as_str())
    }

    /// A lookup finds the scope value `key` of a part of it.
    pub fn finds(&self, key: &str) -> bool {
        self.lookup.is_some() && key == "resource_group"
    }

    const fn checked(
        mut self,
        command: &'static str,
        needs: &'static [&'static str],
        label: &'static str,
    ) -> Self {
        self.status = Some(StatusCheck {
            command,
            needs,
            label,
        });
        self
    }

    const fn looked_up(mut self, resource_type: &'static str) -> Self {
        self.lookup = Some(resource_type);
        self
    }
}

const fn provider(
    key: &'static str,
    slots: &'static [&'static str],
    label: &'static str,
    scope: &'static [&'static str],
) -> Provider {
    Provider {
        key,
        slots,
        label,
        scope,
        status: None,
        lookup: None,
    }
}

const TARGETS: &[&str] = &["deploy.targets"];
const WATCHERS: &[&str] = &["observe.monitoring", "observe.logs"];
const LOGS: &[&str] = &["observe.logs"];
const RESOURCE_GROUP: &[&str] = &["resource_group"];

/// Every provider a part may name: where it runs and how it is watched,
/// which code reads (a status check, exact, see [`StatusCheck`]; its
/// resource-group lookup; the log readers; what doppel sees per area and
/// whether it runs somewhere). Anything else (a registry, a release
/// channel, a secret store, another provider) is said in an entry's
/// sentence, never as a part.
pub const PROVIDERS: &[Provider] = &[
    provider("fly", TARGETS, "Fly.io app", &[]).checked(
        "fly status -a {name}",
        &[],
        "whether the Fly app `{name}` is up",
    ),
    provider("kubernetes", TARGETS, "Kubernetes workload", &["namespace"]).checked(
        "kubectl get deployment {name} -n {namespace} -o wide",
        &["namespace"],
        "whether `{name}` in `{namespace}` is running",
    ),
    provider(
        "azure_web_app",
        TARGETS,
        "Azure App Service",
        RESOURCE_GROUP,
    )
    .checked(
        "az webapp show --name {name} --resource-group {resource_group} --query state -o tsv",
        RESOURCE_GROUP,
        "whether the web app `{name}` is running",
    )
    .looked_up("Microsoft.Web/sites"),
    provider(
        "azure_functions",
        TARGETS,
        "Azure Functions",
        RESOURCE_GROUP,
    )
    .checked(
        "az functionapp show --name {name} --resource-group {resource_group} --query state -o tsv",
        RESOURCE_GROUP,
        "whether the function app `{name}` is running",
    )
    .looked_up("Microsoft.Web/sites"),
    provider(
        "azure_container_app",
        TARGETS,
        "Azure Container Apps",
        RESOURCE_GROUP,
    )
    .checked(
        "az containerapp show --name {name} --resource-group {resource_group} --query \
         properties.runningStatus -o tsv",
        RESOURCE_GROUP,
        "whether the container app `{name}` is running",
    )
    .looked_up("Microsoft.App/containerApps"),
    provider(
        "azure_static_web_app",
        TARGETS,
        "Azure Static Web Apps",
        RESOURCE_GROUP,
    ),
    provider("vercel", TARGETS, "Vercel project", &[]).checked(
        "vercel list {name}",
        &[],
        "the latest deployments of `{name}`",
    ),
    provider("netlify", TARGETS, "Netlify site", &[]),
    provider("cloudflare_workers", TARGETS, "Cloudflare Worker", &[]).checked(
        "wrangler deployments list --name {name}",
        &[],
        "the latest deployments of the Worker `{name}`",
    ),
    provider("heroku", TARGETS, "Heroku app", &[]).checked(
        "heroku ps -a {name}",
        &[],
        "whether the Heroku app `{name}` is up",
    ),
    provider("render", TARGETS, "Render service", &[]),
    provider("railway", TARGETS, "Railway service", &[]),
    provider(
        "cloud_run",
        TARGETS,
        "Google Cloud Run service",
        &["region", "project"],
    ),
    provider(
        "aws_ecs",
        TARGETS,
        "AWS ECS service",
        &["cluster", "region"],
    ),
    provider("aws_lambda", TARGETS, "AWS Lambda function", &["region"]),
    provider("github_pages", TARGETS, "GitHub Pages", &[]),
    provider("server", TARGETS, "a server it is copied to", &[]),
    provider("url", TARGETS, "a URL it is served at", &["path"]).checked(
        "curl -fsS -m 5 https://{name}{path}",
        &["path"],
        "whether `https://{name}{path}` answers",
    ),
    provider(
        "app_insights",
        WATCHERS,
        "Application Insights",
        &["resource_group", "role"],
    ),
    provider(
        "log_analytics",
        LOGS,
        "Log Analytics workspace",
        RESOURCE_GROUP,
    ),
    provider("sentry", WATCHERS, "Sentry", &[]),
    provider("datadog", WATCHERS, "Datadog", &[]),
    provider("new_relic", WATCHERS, "New Relic", &[]),
    provider("grafana", WATCHERS, "Grafana", &[]),
    provider("prometheus", WATCHERS, "Prometheus", &[]),
    provider("cloudwatch", WATCHERS, "CloudWatch", &[]),
    provider(
        "otel_collector",
        WATCHERS,
        "an OpenTelemetry collector",
        &[],
    ),
    provider("uptime", WATCHERS, "an uptime monitor", &[]),
];

/// The provider `key` names.
pub fn find_provider(key: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.key == key)
}

/// A name or scope value code may put into a command: plan 60's charset,
/// `^[A-Za-z0-9][A-Za-z0-9._/:-]{0,79}$`. Defined here once.
pub fn scope_value_ok(v: &str) -> bool {
    let mut chars = v.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && v.len() <= 80
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | ':' | '-'))
}

/// A scope value under `key` code may put into a command: a URL's `path`
/// is `/` followed by a value that passes [`scope_value_ok`] (or nothing);
/// any other value passes it itself.
pub fn scope_ok(key: &str, v: &str) -> bool {
    if key == "path" {
        return v == "/" || v.strip_prefix('/').is_some_and(scope_value_ok);
    }
    scope_value_ok(v)
}

/// Where an entry is written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Cite {
    /// A line of a tracked file as raum showed it; `blob` is the file's git
    /// blob id then.
    File {
        path: String,
        line: u32,
        quote: String,
        blob: String,
    },
    /// One of the agent sessions raum read (harness label, last written).
    Chat { harness: String, at_ms: u64 },
    /// The developer said it in the chat (thread seq).
    Message { seq: u64 },
}

impl Cite {
    /// Code or the developer can check it: a file line or their message.
    pub fn is_firm(&self) -> bool {
        matches!(self, Self::File { .. } | Self::Message { .. })
    }
}

/// A named running thing inside an entry: an app, a cluster, an App
/// Insights component, a registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Part {
    /// A key of [`PROVIDERS`].
    pub provider: String,
    /// Passes [`scope_value_ok`].
    pub name: String,
    /// Only the provider's scope keys.
    pub scope: BTreeMap<String, ScopeValue>,
    /// A pipeline or a deployment targets it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deployed: Option<bool>,
}

/// One scope value of a part, and where it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeValue {
    pub value: String,
    pub from: ScopeFrom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ScopeFrom {
    File { path: String, line: u32 },
    Lookup { at_ms: u64 },
    Message { seq: u64 },
}

/// One answer to a slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Entry {
    /// `u` + six hex characters of `stage.slot`, NUL and the part's
    /// `provider:name` (else the normalised text).
    pub id: String,
    pub stage: LifeStage,
    /// The slot's key within its stage.
    pub slot: String,
    /// Redacted, one line, at most [`MAX_ENTRY_CHARS`].
    pub text: String,
    /// "Does not apply here", with its reason in `text`.
    pub absent: bool,
    pub cites: Vec<Cite>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<Part>,
    pub origin: Origin,
    pub at_ms: u64,
    /// Last written by a pass.
    pub seen_ms: u64,
}

impl Entry {
    /// `stage.slot`.
    pub fn kind(&self) -> String {
        format!("{}.{}", self.stage.key(), self.slot)
    }

    /// Code or the developer can stand behind it: not from an unknown or
    /// outside source, and cited in a file or a message (or said by code or
    /// the developer).
    pub fn confirmed(&self) -> bool {
        self.origin.vouched()
            && (self.cites.iter().any(Cite::is_firm)
                || self.origin == Origin::ObservedByCode
                || self.origin.is_developers())
    }

    /// Its part's name and scope come from a file, a lookup or the owner.
    /// A part named only in a chat is not.
    pub fn part_verified(&self) -> bool {
        self.part.is_some() && self.cites.iter().any(Cite::is_firm)
    }
}

/// How far studying the project came.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct StudyRound {
    /// Studies that failed in a row.
    pub failed: u8,
    /// When a study that read the files last finished; 0: none yet.
    #[serde(alias = "convergedMs")]
    pub studied_ms: u64,
    /// What the full study of this round read, in the owner's words ("12
    /// docs, 40 chats (25 Claude Code, 15 Codex) and 9 infrastructure
    /// files"), for the overview. Empty: nothing.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub listed: String,
}

/// A question of the checklist the study said the material does not
/// answer, and what it would need to see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Unknown {
    pub stage: LifeStage,
    /// The question's key within its stage.
    pub slot: String,
    /// The study's words: redacted, one line, at most [`MAX_ENTRY_CHARS`].
    pub text: String,
    /// A line that points at it, if the study gave one that checks out.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cites: Vec<Cite>,
    pub at_ms: u64,
}

/// The one overview message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Overview {
    pub shown_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// Shown from the files alone after studies kept failing.
    pub files_only: bool,
    /// Stage key → the line the owner was last told for where it runs, how
    /// it is watched and releases; a later study that changes one says so.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub announced: BTreeMap<String, String>,
}

/// The project model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Understanding {
    pub entries: Vec<Entry>,
    /// What the study said it could not find, one per question.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unknown: Vec<Unknown>,
    /// Stage key → digest of its material.
    pub material: BTreeMap<String, String>,
    /// Last daily check.
    pub fresh_at_ms: u64,
    pub round: StudyRound,
    pub overview: Overview,
    /// The one open check question, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<CheckQuestion>,
    pub last_question_ms: u64,
    /// Scope values to look up once the owner allowed it.
    pub lookups: Vec<Lookup>,
    /// Stages the daily check wants studied again
    /// ([`study::Freshen::restudy`]); cleared by the study that does.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub restudy: BTreeSet<LifeStage>,
}

/// What a pass, the survey or the owner wants to note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryDraft {
    pub slot: &'static Slot,
    pub text: String,
    pub absent: bool,
    pub cites: Vec<Cite>,
    pub part: Option<Part>,
}

/// Something nobody has found: a question the study said the material does
/// not answer, or a stage with nothing found at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    pub stage: LifeStage,
    /// `stage.slot` for a question, the stage's key for a whole stage.
    pub key: String,
    /// The owner's words for what is missing ("how it is monitored").
    pub missing: &'static str,
    /// The owner's words, in a sentence.
    pub line: String,
}

/// A part, as plan 60 and the checks read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartRef<'a> {
    /// The entry's id.
    pub id: &'a str,
    pub stage: LifeStage,
    pub provider: &'a str,
    pub name: &'a str,
    pub scope: BTreeMap<&'a str, &'a str>,
    pub verified: bool,
    pub origin: Origin,
    pub deployed: Option<bool>,
}

/// An entry's id: `u` + hex6 of `stage.slot`, NUL, and the part's
/// `provider:name` (lowercase) or the normalised text.
pub fn entry_id(slot: &Slot, part: Option<&Part>, text: &str) -> String {
    let key = match part {
        Some(p) => format!("{}:{}", p.provider, p.name.to_lowercase()),
        None => text
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect(),
    };
    format!("u{}", hex6(&format!("{}\0{key}", slot.kind())))
}

/// A draft made safe and checked, with its id.
struct Prepared {
    slot: &'static Slot,
    id: String,
    text: String,
    absent: bool,
    cites: Vec<Cite>,
    part: Option<Part>,
}

fn clean_cite(cite: Cite) -> Cite {
    match cite {
        Cite::File {
            path,
            line,
            quote,
            blob,
        } => Cite::File {
            path: clip(path.trim(), MAX_PATH_CHARS),
            line,
            quote: clean_text(&quote, MAX_QUOTE_CHARS),
            blob: clip(blob.trim(), 64),
        },
        Cite::Chat { harness, at_ms } => Cite::Chat {
            harness: clean_label(&harness),
            at_ms,
        },
        Cite::Message { seq } => Cite::Message { seq },
    }
}

fn clean_part(slot: &Slot, part: Part) -> Result<Part, Refusal> {
    if !slot.part {
        return Err(Refusal::Invalid);
    }
    let provider = find_provider(part.provider.trim()).ok_or(Refusal::Invalid)?;
    if !provider.fits(slot) {
        return Err(Refusal::Invalid);
    }
    let name = part.name.trim().to_string();
    if !scope_value_ok(&name) {
        return Err(Refusal::Invalid);
    }
    let scope = part
        .scope
        .into_iter()
        .filter(|(key, v)| provider.scope.contains(&key.as_str()) && scope_ok(key, &v.value))
        .collect();
    Ok(Part {
        provider: provider.key.to_string(),
        name,
        scope,
        deployed: part.deployed,
    })
}

pub(crate) fn json(entry: &Entry) -> Value {
    serde_json::to_value(entry).unwrap_or(Value::Null)
}

/// Add scope keys the part lacked; the owner's value replaces one from a
/// file or a lookup.
fn merge_scope(into: &mut Part, from: BTreeMap<String, ScopeValue>) {
    for (key, value) in from {
        match into.scope.get(&key) {
            None => {
                into.scope.insert(key, value);
            }
            Some(old)
                if matches!(value.from, ScopeFrom::Message { .. })
                    && !matches!(old.from, ScopeFrom::Message { .. }) =>
            {
                into.scope.insert(key, value);
            }
            Some(_) => {}
        }
    }
}

impl Understanding {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// The first overview was shown: elective work may start.
    pub fn ready(&self) -> bool {
        self.overview.shown_ms > 0
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// The entries of one slot, oldest first.
    pub fn in_slot<'a>(&'a self, slot: &'a Slot) -> impl Iterator<Item = &'a Entry> + 'a {
        self.entries
            .iter()
            .filter(move |e| e.stage == slot.stage && e.slot == slot.key)
    }

    fn prepare(d: EntryDraft, origin: Origin) -> Result<Prepared, Refusal> {
        let text = clean_text(&d.text, MAX_ENTRY_CHARS);
        if text.is_empty() {
            return Err(Refusal::Empty);
        }
        let part = d.part.map(|p| clean_part(d.slot, p)).transpose()?;
        if d.cites.is_empty() && !origin.is_developers() {
            return Err(Refusal::NoEvidence);
        }
        let mut cites: Vec<Cite> = Vec::new();
        for cite in d.cites.into_iter().map(clean_cite) {
            if !cites.contains(&cite) {
                cites.push(cite);
            }
        }
        cites.truncate(MAX_CITES);
        let id = entry_id(d.slot, part.as_ref(), &text);
        Ok(Prepared {
            slot: d.slot,
            id,
            text,
            absent: d.absent,
            cites,
            part,
        })
    }

    /// The developer's own entries cover this draft (review 3 F3): one
    /// names the same part and they said it is wrong, or one answers the
    /// same question, unless both name parts (another part of where it
    /// runs may sit beside theirs). Their entry with the same id takes
    /// what it adds (cites, scope), unless they said it is wrong.
    fn owner_said(&self, p: &Prepared) -> bool {
        self.entries
            .iter()
            .filter(|o| o.origin.is_developers())
            .any(|o| {
                if o.id == p.id {
                    return o.absent;
                }
                covers(o, p.slot, p.part.as_ref())
            })
    }

    /// The developer's entry `id` was just written: what is not theirs and
    /// it covers goes.
    fn make_way(&mut self, id: &str) {
        let Some(owner) = self.entry(id).cloned() else {
            return;
        };
        self.entries.retain(|e| {
            e.origin.is_developers()
                || e.id == owner.id
                || parse_slot(&e.kind()).is_none_or(|slot| !covers(&owner, slot, e.part.as_ref()))
        });
    }

    /// Note what `origin` stands behind. Returns the entry's id.
    ///
    /// Refuses empty text and a part that does not fit the slot or whose
    /// name fails [`scope_value_ok`] (`Invalid`), anything not the
    /// developer's without a cite (`NoEvidence`), anything not the
    /// developer's where their own entries cover it (`TurnedDown`), and a
    /// slot full of the developer's or code's entries (`Full`). A duplicate
    /// refreshes the entry, merges its cites and scope and takes the better
    /// origin.
    pub fn add(&mut self, d: EntryDraft, origin: Origin, now: u64) -> Result<String, Refusal> {
        let p = Self::prepare(d, origin)?;
        self.insert(p, origin, now)
    }

    fn insert(&mut self, p: Prepared, origin: Origin, now: u64) -> Result<String, Refusal> {
        if !origin.is_developers() && self.owner_said(&p) {
            return Err(Refusal::TurnedDown);
        }
        if let Some(e) = self.entries.iter_mut().find(|e| e.id == p.id) {
            e.seen_ms = now;
            for cite in p.cites {
                if !e.cites.contains(&cite) {
                    e.cites.push(cite);
                }
            }
            if e.cites.len() > MAX_CITES {
                let extra = e.cites.len() - MAX_CITES;
                e.cites.drain(..extra);
            }
            if origin > e.origin {
                e.origin = origin;
                e.text = p.text;
                e.absent = p.absent;
            }
            if let (Some(into), Some(from)) = (e.part.as_mut(), p.part) {
                merge_scope(into, from.scope);
                into.deployed = from.deployed.or(into.deployed);
            }
            return Ok(p.id);
        }
        let in_slot: Vec<(usize, &Entry)> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.stage == p.slot.stage && e.slot == p.slot.key)
            .collect();
        if in_slot.len() >= MAX_PER_SLOT {
            // Make way: the oldest model entry no more trusted than this
            // one, never the developer's or code's.
            let oldest = in_slot
                .iter()
                .filter(|(_, e)| is_model(e.origin) && e.origin <= origin)
                .min_by_key(|(_, e)| e.at_ms)
                .map(|(i, _)| *i)
                .ok_or(Refusal::Full)?;
            self.entries.remove(oldest);
        }
        if self.entries.len() >= MAX_ENTRIES {
            return Err(Refusal::Full);
        }
        self.entries.push(Entry {
            id: p.id.clone(),
            stage: p.slot.stage,
            slot: p.slot.key.to_string(),
            text: p.text,
            absent: p.absent,
            cites: p.cites,
            part: p.part,
            origin,
            at_ms: now,
            seen_ms: now,
        });
        Ok(p.id)
    }

    /// Forget the entry `id` on behalf of `by`: the developer's entries only
    /// on their own behalf.
    pub fn forget_entry(&mut self, id: &str, by: Origin) -> Result<Change, Refusal> {
        let at = self
            .entries
            .iter()
            .position(|e| e.id == id)
            .ok_or(Refusal::NotFound)?;
        if self.entries[at].origin.is_developers() && !by.is_developers() {
            return Err(Refusal::Protected);
        }
        let entry = self.entries.remove(at);
        Ok(Change {
            target: entry.id.clone(),
            before: Some(json(&entry)),
            after: None,
            line: format!("Taken out: {}", entry.text),
        })
    }

    /// The developer said entry `id` is wrong (message `seq`; review 3 F3):
    /// it goes, and their correction is their own entry in its place, "Not
    /// …" in that question. For a part it names the part and does not
    /// apply, so no check is built from it and the part is not noted again
    /// by anyone else. `before` is the entry, `after` the correction.
    pub fn called_wrong(&mut self, id: &str, seq: u64, now: u64) -> Result<Change, Refusal> {
        let at = self
            .entries
            .iter()
            .position(|e| e.id == id)
            .ok_or(Refusal::NotFound)?;
        let slot = parse_slot(&self.entries[at].kind()).ok_or(Refusal::Invalid)?;
        let wrong = self.entries.remove(at);
        let (text, part) = match &wrong.part {
            Some(part) => (
                format!("Not {}", part_label(part)),
                Some(Part {
                    provider: part.provider.clone(),
                    name: part.name.clone(),
                    ..Part::default()
                }),
            ),
            None => (format!("Not \"{}\"", wrong.text), None),
        };
        let draft = EntryDraft {
            slot,
            text,
            absent: part.is_some(),
            cites: vec![Cite::Message { seq }],
            part,
        };
        let added = Self::prepare(draft, Origin::DeveloperTyped)
            .and_then(|p| self.insert(p, Origin::DeveloperTyped, now));
        let id = match added {
            Ok(id) => id,
            Err(e) => {
                self.entries.insert(at, wrong);
                return Err(e);
            }
        };
        self.make_way(&id);
        let after = self.entry(&id).map(json);
        Ok(Change {
            target: wrong.id.clone(),
            before: Some(json(&wrong)),
            after,
            line: format!("Taken out: {}", wrong.text),
        })
    }

    /// Undo of the developer's note or correction (review 3 F3): `after`
    /// must still be there as it was left (apart from when a pass last
    /// wrote it); it goes, and `before` comes back. `WrongState` when it
    /// changed since or another entry holds `before`'s id, `NotFound` when
    /// it is gone.
    pub fn put_back(&mut self, after: &Entry, before: Option<Entry>) -> Result<(), Refusal> {
        let at = self
            .entries
            .iter()
            .position(|e| e.id == after.id)
            .ok_or(Refusal::NotFound)?;
        let settled = |e: &Entry| Entry {
            seen_ms: 0,
            ..e.clone()
        };
        if settled(&self.entries[at]) != settled(after) {
            return Err(Refusal::WrongState);
        }
        if let Some(b) = &before {
            if b.id != after.id && self.entry(&b.id).is_some() {
                return Err(Refusal::WrongState);
            }
        }
        match before {
            Some(b) => self.entries[at] = b,
            None => {
                self.entries.remove(at);
            }
        }
        Ok(())
    }

    /// What the developer said in the chat (message `seq`) about `slot`
    /// (`stage.slot`): typed by them, citing their message, scope values
    /// from it. What is not theirs and it covers goes.
    pub fn note_from_owner(
        &mut self,
        slot: &str,
        text: &str,
        part: Option<Part>,
        seq: u64,
        now: u64,
    ) -> Result<Change, Refusal> {
        let slot = parse_slot(slot).ok_or(Refusal::Invalid)?;
        let part = part.map(|mut p| {
            for value in p.scope.values_mut() {
                value.from = ScopeFrom::Message { seq };
            }
            p
        });
        let draft = EntryDraft {
            slot,
            text: text.to_string(),
            absent: false,
            cites: vec![Cite::Message { seq }],
            part,
        };
        let p = Self::prepare(draft, Origin::DeveloperTyped)?;
        let before = self.entry(&p.id).map(json);
        let id = self.insert(p, Origin::DeveloperTyped, now)?;
        self.make_way(&id);
        let entry = self.entry(&id).cloned().unwrap_or_default();
        Ok(Change {
            target: id,
            before,
            after: Some(json(&entry)),
            line: format!("Noted: {}", entry.text),
        })
    }

    /// The study said the material does not answer `slot`: what it would
    /// need to see, and a line that points at it if it gave one. Replaces
    /// what was said about the question before. Refuses empty text.
    pub fn note_unknown(
        &mut self,
        slot: &Slot,
        text: &str,
        cites: Vec<Cite>,
        now: u64,
    ) -> Result<(), Refusal> {
        let text = clean_text(text, MAX_ENTRY_CHARS);
        if text.is_empty() {
            return Err(Refusal::Empty);
        }
        let mut cites: Vec<Cite> = cites.into_iter().map(clean_cite).collect();
        cites.dedup();
        cites.truncate(MAX_CITES);
        self.unknown
            .retain(|u| !(u.stage == slot.stage && u.slot == slot.key));
        self.unknown.push(Unknown {
            stage: slot.stage,
            slot: slot.key.to_string(),
            text,
            cites,
            at_ms: now,
        });
        Ok(())
    }

    /// Forget what was said to be unknown about `slot`: it was answered.
    pub fn answered(&mut self, slot: &Slot) {
        self.unknown
            .retain(|u| !(u.stage == slot.stage && u.slot == slot.key));
    }

    /// What nobody has found, in stage and question order: each question
    /// the study said it could not answer, and each stage with no entry and
    /// no such question at all.
    pub fn gaps(&self) -> Vec<Gap> {
        let mut gaps = Vec::new();
        for stage in LifeStage::ALL {
            let before = gaps.len();
            for slot in stage_slots(stage) {
                if let Some(u) = self.unknown_of(slot) {
                    let mut line = format!("I could not find {}. {}", slot.missing, u.text);
                    if !line.ends_with(['.', '!', '?']) {
                        line.push('.');
                    }
                    gaps.push(Gap {
                        stage,
                        key: slot.kind(),
                        missing: slot.missing,
                        line,
                    });
                }
            }
            if gaps.len() == before && !self.entries.iter().any(|e| e.stage == stage) {
                gaps.push(Gap {
                    stage,
                    key: stage.key().to_string(),
                    missing: stage.missing(),
                    line: format!("I could not find {}.", stage.missing()),
                });
            }
        }
        gaps
    }

    /// What the study said it could not find about `slot`.
    pub fn unknown_of(&self, slot: &Slot) -> Option<&Unknown> {
        self.unknown
            .iter()
            .find(|u| u.stage == slot.stage && u.slot == slot.key)
    }

    /// The files (or the owner) say it runs somewhere: a verified target
    /// part, not absent, not marked as not deployed, from a vouched origin.
    /// A registry is not where it runs.
    pub fn says_deployed(&self) -> bool {
        self.entries.iter().any(|e| {
            e.stage == LifeStage::Deploy
                && e.slot == "targets"
                && !e.absent
                && e.part_verified()
                && e.part.as_ref().is_some_and(|p| p.deployed != Some(false))
                && e.origin.vouched()
        })
    }

    /// Every named running thing.
    pub fn parts(&self) -> Vec<PartRef<'_>> {
        self.entries
            .iter()
            .filter(|e| !e.absent)
            .filter_map(|e| {
                let part = e.part.as_ref()?;
                Some(PartRef {
                    id: &e.id,
                    stage: e.stage,
                    provider: &part.provider,
                    name: &part.name,
                    scope: part
                        .scope
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.value.as_str()))
                        .collect(),
                    verified: e.part_verified(),
                    origin: e.origin,
                    deployed: part.deployed,
                })
            })
            .collect()
    }

    /// "Azure App Service `raum-web` (infra/main.bicep:41)"; "(you said
    /// so)" for the owner's; nothing after a part seen only in a chat.
    pub fn part_line(&self, entry_id: &str) -> Option<String> {
        let entry = self.entry(entry_id)?;
        let part = entry.part.as_ref()?;
        let file = entry.cites.iter().find_map(|c| match c {
            Cite::File { path, line, .. } => Some(format!(" ({path}:{line})")),
            _ => None,
        });
        let place = file.unwrap_or_else(|| {
            if entry
                .cites
                .iter()
                .any(|c| matches!(c, Cite::Message { .. }))
            {
                " (you said so)".to_string()
            } else {
                String::new()
            }
        });
        Some(format!("{}{place}", part_label(part)))
    }

    /// One stage's pieces in slot order. The prompt also names each
    /// question the study could not answer.
    fn pieces(&self, stage: LifeStage, voice: Voice) -> Vec<String> {
        let mut pieces: Vec<String> = Vec::new();
        for slot in stage_slots(stage) {
            pieces.extend(self.in_slot(slot).map(|e| piece(e, voice)));
            if voice == Voice::Prompt && self.unknown_of(slot).is_some() {
                // "Where it runs: not found", not "Where it runs: where it
                // runs: not found".
                if slot.missing.eq_ignore_ascii_case(stage.label()) {
                    pieces.push("not found".to_string());
                } else {
                    pieces.push(format!("{}: not found", slot.missing));
                }
            }
        }
        pieces
    }

    fn joined(&self, stage: LifeStage, voice: Voice) -> String {
        let pieces = self.pieces(stage, voice);
        if pieces.is_empty() {
            return "not found".to_string();
        }
        let more = pieces.len().saturating_sub(PIECES_PER_STAGE);
        let mut line = pieces
            .iter()
            .take(PIECES_PER_STAGE)
            .map(|p| clip(p, MAX_PIECE_CHARS))
            .collect::<Vec<_>>()
            .join("; ");
        if more > 0 {
            let _ = write!(line, " (and {more} more)");
        }
        line
    }

    /// One stage in a line, for the owner: its entries in slot order (at
    /// most three, then "(and n more)"), "None: …" for what does not apply,
    /// "(not confirmed in the files)" on what is thin, "not found" when
    /// there is nothing.
    pub fn stage_line(&self, stage: LifeStage) -> String {
        self.joined(stage, Voice::Owner)
    }

    /// The "# How this project works" block below its heading (plan 25
    /// §3.14): what it is, one line per stage, what doppel can and cannot
    /// see; at most [`MODEL_PROMPT_CHARS`] with the heading. With no entry
    /// and no unknown yet, one sentence stands for the nine stages; what
    /// doppel can and cannot see is kept either way, so a part it could not
    /// look at never reads as fine.
    pub fn prompt_lines(&self, sights: &[StageSight]) -> Vec<String> {
        let seen: Vec<&Sight> = sights.iter().flat_map(|s| &s.sights).collect();
        let can: Vec<&str> = seen
            .iter()
            .filter(|s| s.status == SightStatus::Allowed)
            .map(|s| s.what.as_str())
            .collect();
        let cannot: Vec<String> = seen
            .iter()
            .filter_map(|s| s.not_seen_label())
            .take(MAX_NOT_SEEN)
            .collect();
        let mut tail = Vec::new();
        if !can.is_empty() {
            tail.push(format!("- doppel can see: {}", can.join(", ")));
        }
        if !cannot.is_empty() {
            tail.push(format!("- doppel cannot see: {}", cannot.join(", ")));
        }
        if self.entries.is_empty() && self.unknown.is_empty() {
            let nothing = if self.ready() {
                "Nothing about how this project works has been found yet, which does not mean it \
                 is not there."
            } else {
                "doppel has not studied this project yet, so nothing about how it works is known."
            };
            return std::iter::once(nothing.to_string())
                .chain(tail.iter().map(|l| clip(l, 240)))
                .collect();
        }
        let intro = if self.ready() {
            "From its files and chats. \"not found\" means nobody has found it yet, not that it \
             does not exist."
        } else {
            "doppel is still reading this project; much below is not known yet."
        };
        let stages: Vec<String> = LifeStage::ALL
            .into_iter()
            .map(|stage| {
                let line = self.joined(stage, Voice::Prompt);
                if stage == LifeStage::Security {
                    format!("- {}: {line} (names only)", stage.label())
                } else {
                    format!("- {}: {line}", stage.label())
                }
            })
            .collect();
        let heading = PROMPT_HEADING.chars().count() + 1;
        let mut lines = Vec::new();
        for max in [240, 200, 160, 120, 80] {
            lines = std::iter::once(intro.to_string())
                .chain(stages.iter().map(|l| clip(l, max)))
                .chain(tail.iter().map(|l| clip(l, max)))
                .collect();
            let size: usize = lines.iter().map(|l| l.chars().count() + 1).sum();
            if heading + size <= MODEL_PROMPT_CHARS {
                break;
            }
        }
        lines
    }
}

/// The heading [`Understanding::prompt_lines`] go under.
pub const PROMPT_HEADING: &str = "# How this project works";

/// Who a stage line is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Voice {
    /// The overview and the settings view.
    Owner,
    /// A model's prompt.
    Prompt,
}

/// A model wrote it (or nobody knows who): neither the developer nor code.
fn is_model(origin: Origin) -> bool {
    !origin.is_developers() && origin != Origin::ObservedByCode
}

/// The developer's entry `owner` covers an entry in `slot` naming `part`:
/// it names the same part and does not apply (they said it is wrong), or
/// it answers the same question and not both name parts.
fn covers(owner: &Entry, slot: &Slot, part: Option<&Part>) -> bool {
    let same_part = matches!((&owner.part, part), (Some(a), Some(b))
        if a.provider == b.provider && a.name.eq_ignore_ascii_case(&b.name));
    let same_slot = owner.stage == slot.stage && owner.slot == slot.key;
    (same_part && owner.absent) || (same_slot && !(owner.part.is_some() && part.is_some()))
}

/// "Fly.io app `raum-web`".
pub(crate) fn part_label(part: &Part) -> String {
    let label = find_provider(&part.provider).map_or(part.provider.as_str(), |p| p.label);
    format!("{label} `{}`", part.name)
}

/// An entry in a stage line.
fn piece(e: &Entry, voice: Voice) -> String {
    if e.absent {
        // "Not Fly.io app `shop-web`": the developer said it is wrong.
        return if e.part.is_some() {
            e.text.clone()
        } else {
            format!("None: {}", e.text)
        };
    }
    let mut out = match &e.part {
        Some(part) => format!("{}: {}", part_label(part), e.text),
        None => e.text.clone(),
    };
    if !e.confirmed() {
        out.push_str(match voice {
            Voice::Owner => " (not confirmed in the files)",
            Voice::Prompt => " (not sure)",
        });
    }
    out
}

#[cfg(test)]
mod tests;
