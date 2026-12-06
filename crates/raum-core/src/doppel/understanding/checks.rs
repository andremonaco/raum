//! The read-only checks doppel wants, asked as one question (plan 25
//! §3.10). The data lives here; the commands are built by code from parts
//! verified in the files, never by a model.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{Entry, ScopeFrom, ScopeValue, UPDATE_QUESTION_GAP_MS, json, scope_ok, scope_value_ok};
use crate::doppel::duty::operate::{OperateWay, observe, target_item};
use crate::doppel::knowledge::{LogTarget, MAX_LOG_TARGETS, ProbeStatus, validate_probe};
use crate::doppel::model::{Ledger, Refusal};
use crate::doppel::origin::Origin;
use crate::doppel::situation::Change;

/// What an item of the question runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    /// A status check of a part.
    #[default]
    Status,
    /// Find a scope value once, then the status check with it.
    LookupThenStatus,
    /// Read errors from a log target (plan 60's P6.10).
    Errors,
}

/// One item of the check question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckItem {
    /// Probe id, lookup id or log target id.
    pub key: String,
    pub kind: CheckKind,
    /// The entry id of the part it is built from.
    pub part: String,
    /// Code-made, in the owner's words.
    pub label: String,
    /// The exact command.
    pub command: String,
    /// What leaves the computer, for an `Errors` item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub left_out: bool,
}

/// The one question for a set of checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckQuestion {
    pub id: String,
    pub items: Vec<CheckItem>,
    pub asked_ms: u64,
    /// Asked under the first overview.
    pub first: bool,
}

/// A scope value the files do not give, looked up once by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Lookup {
    pub id: String,
    /// The entry id of the part.
    pub part: String,
    /// The scope key it finds (`resource_group`).
    pub key: String,
    pub command: String,
    /// The status check built with the value, `<resource group>` standing
    /// in for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub then: Option<String>,
    pub allowed_ms: u64,
    pub done_ms: u64,
    /// The question it was asked in.
    pub question: String,
    /// Why it found nothing usable, for the part's sight.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
}

impl Lookup {
    /// Allowed, and not run yet.
    pub fn due(&self) -> bool {
        self.allowed_ms > 0 && self.done_ms == 0
    }

    /// Left out or not allowed: never run, and not asked again.
    pub fn denied(&self) -> bool {
        self.allowed_ms == 0 && self.done_ms > 0
    }
}

/// Why a check no longer runs after the developer called its part wrong.
pub const PART_WRONG_PAUSED: &str = "built from something you said is wrong";

/// A status check code builds for a part of one provider (plan 25 §3.10).
/// Flags checked against the CLIs' own `--help`: az 2.81.0 (`webapp show`,
/// `functionapp show`, `containerapp show`: `--name`, `--resource-group`,
/// `--query`, `-o`), kubectl 1.34.1 (`get`, `-n`, `-o wide`), curl 8.7.1.
/// Not installed here, checked against their reference pages: `fly status`
/// (`-a`, one-shot unless `--watch`), `heroku ps` (`-a`), `wrangler
/// deployments list` (`--name`), `vercel list [project]` (the `ls` alias is
/// not documented).
#[derive(Debug, Clone, Copy)]
pub struct StatusCheck {
    pub provider: &'static str,
    /// `{name}` and each of `needs` as `{key}`.
    pub command: &'static str,
    /// Scope keys the command needs.
    pub needs: &'static [&'static str],
    pub label: &'static str,
}

const fn status(
    provider: &'static str,
    command: &'static str,
    needs: &'static [&'static str],
    label: &'static str,
) -> StatusCheck {
    StatusCheck {
        provider,
        command,
        needs,
        label,
    }
}

const RG: &[&str] = &["resource_group"];

/// Every status check code may build, exact.
pub const STATUS_CHECKS: &[StatusCheck] = &[
    status(
        "fly",
        "fly status -a {name}",
        &[],
        "whether the Fly app `{name}` is up",
    ),
    status(
        "kubernetes",
        "kubectl get deployment {name} -n {namespace} -o wide",
        &["namespace"],
        "whether `{name}` in `{namespace}` is running",
    ),
    status(
        "azure_web_app",
        "az webapp show --name {name} --resource-group {resource_group} --query state -o tsv",
        RG,
        "whether the web app `{name}` is running",
    ),
    status(
        "azure_functions",
        "az functionapp show --name {name} --resource-group {resource_group} --query state -o tsv",
        RG,
        "whether the function app `{name}` is running",
    ),
    status(
        "azure_container_app",
        "az containerapp show --name {name} --resource-group {resource_group} --query \
         properties.runningStatus -o tsv",
        RG,
        "whether the container app `{name}` is running",
    ),
    status(
        "heroku",
        "heroku ps -a {name}",
        &[],
        "whether the Heroku app `{name}` is up",
    ),
    status(
        "cloudflare_workers",
        "wrangler deployments list --name {name}",
        &[],
        "the latest deployments of the Worker `{name}`",
    ),
    status(
        "vercel",
        "vercel list {name}",
        &[],
        "the latest deployments of `{name}`",
    ),
    status(
        "url",
        "curl -fsS -m 5 https://{name}{path}",
        &["path"],
        "whether `https://{name}{path}` answers",
    ),
];

/// A scope value looked up once by name, for these providers.
#[derive(Debug, Clone, Copy)]
pub struct LookupRule {
    pub providers: &'static [&'static str],
    pub key: &'static str,
    pub resource_type: &'static str,
}

/// Every lookup code may build.
pub const LOOKUPS: &[LookupRule] = &[
    LookupRule {
        providers: &["azure_web_app", "azure_functions"],
        key: "resource_group",
        resource_type: "Microsoft.Web/sites",
    },
    LookupRule {
        providers: &["azure_container_app"],
        key: "resource_group",
        resource_type: "Microsoft.App/containerApps",
    },
    LookupRule {
        providers: &["app_insights"],
        key: "resource_group",
        resource_type: "Microsoft.Insights/components",
    },
    LookupRule {
        providers: &["log_analytics"],
        key: "resource_group",
        resource_type: "Microsoft.OperationalInsights/workspaces",
    },
];

const LOOKUP_COMMAND: &str =
    "az resource list --name {name} --resource-type {type} --query [].resourceGroup -o tsv";

/// How a looked-up value stands in for itself in [`Lookup::then`].
fn placeholder(key: &str) -> String {
    format!("<{}>", key.replace('_', " "))
}

/// `template` with `{name}` and the scope values of `needs` filled in, or
/// `None` when one is missing or fails its charset.
fn fill(
    template: &str,
    name: &str,
    scope: &BTreeMap<String, ScopeValue>,
    needs: &[&str],
) -> Option<String> {
    if !scope_value_ok(name) {
        return None;
    }
    let mut out = template.replace("{name}", name);
    for key in needs {
        let value = &scope.get(*key)?.value;
        if !scope_ok(key, value) {
            return None;
        }
        out = out.replace(&format!("{{{key}}}"), value);
    }
    Some(out)
}

/// The status check of `entry`'s part, its command passing
/// [`validate_probe`] alone, and its label. `None` when the part is not one
/// code may build a check from, or a value is missing.
pub fn status_check(entry: &Entry) -> Option<(String, String)> {
    let part = buildable(entry)?;
    let check = STATUS_CHECKS.iter().find(|c| c.provider == part.provider)?;
    let command = fill(check.command, &part.name, &part.scope, check.needs)?;
    validate_probe(&command).ok()?;
    let label = fill(check.label, &part.name, &part.scope, check.needs)?;
    Some((command, label))
}

/// The part of an entry checks may be built from: verified in a file, a
/// lookup or the owner's own words, from no outside or unknown source,
/// and not "does not apply".
fn buildable(entry: &Entry) -> Option<&super::Part> {
    (entry.part_verified()
        && !entry.absent
        && !matches!(entry.origin, Origin::ModelFromOutsideText | Origin::Unknown))
    .then_some(entry.part.as_ref()?)
}

/// The lookup for `entry`'s part when its status check lacks a scope value
/// a lookup finds: (key, lookup command, the status command with the
/// placeholder, label).
fn lookup_for(entry: &Entry) -> Option<(String, String, String, String)> {
    let part = buildable(entry)?;
    let check = STATUS_CHECKS.iter().find(|c| c.provider == part.provider)?;
    let rule = LOOKUPS
        .iter()
        .find(|r| r.providers.contains(&part.provider.as_str()))?;
    if part.scope.contains_key(rule.key) || !check.needs.contains(&rule.key) {
        return None;
    }
    let command = fill(LOOKUP_COMMAND, &part.name, &BTreeMap::new(), &[])?
        .replace("{type}", rule.resource_type);
    validate_probe(&command).ok()?;
    let mut scope = part.scope.clone();
    scope.insert(
        rule.key.to_string(),
        ScopeValue {
            value: "PLACEHOLDER".into(),
            from: ScopeFrom::Lookup { at_ms: 0 },
        },
    );
    let then = fill(check.command, &part.name, &scope, check.needs)?
        .replace("PLACEHOLDER", &placeholder(rule.key));
    let label = fill(check.label, &part.name, &scope, check.needs)?;
    Some((rule.key.to_string(), command, then, label))
}

/// The label of the check code would build for `entry`'s part, directly or
/// after a lookup; `None` when it builds none.
pub fn check_label(entry: &Entry) -> Option<String> {
    status_check(entry)
        .map(|(_, label)| label)
        .or_else(|| lookup_for(entry).map(|(.., label)| label))
}

/// A scope value the status check of `entry`'s part needs, the files do
/// not give and no lookup can find: the key, in words ("resource group").
pub fn missing_scope(entry: &Entry) -> Option<String> {
    let part = entry.part.as_ref()?;
    let check = STATUS_CHECKS.iter().find(|c| c.provider == part.provider)?;
    let looked_up = LOOKUPS
        .iter()
        .find(|r| r.providers.contains(&part.provider.as_str()))
        .map(|r| r.key);
    check
        .needs
        .iter()
        .find(|key| !part.scope.contains_key(**key) && looked_up != Some(**key))
        .map(|key| key.replace('_', " "))
}

/// A status check template exists for `provider`.
pub fn has_template(provider: &str) -> bool {
    STATUS_CHECKS.iter().any(|c| c.provider == provider)
}

/// `p` + six hex characters of `text`, not yet used by a probe or lookup.
fn check_id(ledger: &Ledger, prefix: &str, text: &str) -> String {
    let mut salt = 0u32;
    loop {
        let digest = Sha256::new()
            .chain_update(text.as_bytes())
            .chain_update(salt.to_le_bytes())
            .finalize();
        let id = digest.iter().take(3).fold(prefix.to_string(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
        let taken = ledger.knowledge.probes.iter().any(|p| p.id == id)
            || ledger.understanding.lookups.iter().any(|l| l.id == id);
        if !taken {
            return id;
        }
        salt += 1;
    }
}

/// Every check the model's parts allow that is not yet allowed, denied or
/// asked (plan 25 §3.10), and the proposed probes no question holds yet
/// (from a look or a chat after the overview). The keys of new items are
/// empty until [`open_check_question`] stores them.
pub fn wanted_checks(ledger: &Ledger, _now: u64) -> Vec<CheckItem> {
    let known = |command: &str| ledger.knowledge.probes.iter().any(|p| p.command == command);
    let mut items: Vec<CheckItem> = Vec::new();
    for entry in &ledger.understanding.entries {
        if let Some((command, label)) = status_check(entry) {
            if !known(&command) {
                items.push(CheckItem {
                    kind: CheckKind::Status,
                    part: entry.id.clone(),
                    label,
                    command,
                    ..CheckItem::default()
                });
            }
            continue;
        }
        let Some((key, lookup, then, label)) = lookup_for(entry) else {
            continue;
        };
        let asked = ledger
            .understanding
            .lookups
            .iter()
            .any(|l| l.part == entry.id && l.key == key);
        if !asked {
            items.push(CheckItem {
                kind: CheckKind::LookupThenStatus,
                part: entry.id.clone(),
                label,
                command: format!("{lookup} then {then}"),
                ..CheckItem::default()
            });
        }
    }
    for probe in &ledger.knowledge.probes {
        if probe.status == ProbeStatus::Proposed && probe.set.is_none() && probe.paused.is_none() {
            items.push(CheckItem {
                key: probe.id.clone(),
                kind: CheckKind::Status,
                part: probe.part.clone().unwrap_or_default(),
                label: probe.purpose.clone(),
                command: probe.command.clone(),
                ..CheckItem::default()
            });
        }
    }
    // Log targets proposed by a chat turn or built from a paused probe
    // (plan 60 §3.5), and the paused probes no target can be built from.
    for target in &ledger.knowledge.log_targets {
        if target.status == ProbeStatus::Proposed && target.set.is_none() {
            let (label, note) = target_item(target);
            items.push(CheckItem {
                key: target.id.clone(),
                kind: CheckKind::Errors,
                label,
                command: target.command(),
                note: Some(note),
                ..CheckItem::default()
            });
        }
    }
    // Parts of the operate stage code can count errors in (plan 60 §3.9):
    // a target is proposed for each when the question opens, while there is
    // room for one.
    let mut room = MAX_LOG_TARGETS.saturating_sub(ledger.knowledge.live_targets().count());
    for part in ledger.understanding.parts() {
        if room == 0 {
            break;
        }
        let Some(OperateWay::Target(p)) = observe(&part) else {
            continue;
        };
        let kept = ledger.knowledge.log_targets.iter().any(|t| {
            t.part.as_deref() == Some(part.id) || (t.provider == p.provider && t.scope == p.scope)
        });
        if kept {
            continue;
        }
        let target = LogTarget {
            provider: p.provider,
            scope: p.scope,
            label: p.label,
            ..LogTarget::default()
        };
        let (label, note) = target_item(&target);
        items.push(CheckItem {
            kind: CheckKind::Errors,
            part: part.id.to_string(),
            label,
            command: target.command(),
            note: Some(note),
            ..CheckItem::default()
        });
        room -= 1;
    }
    for probe in ledger.knowledge.unconvertible_probes() {
        let (label, note) = crate::doppel::duty::operate::unconvertible_item(probe);
        items.push(CheckItem {
            key: probe.id.clone(),
            kind: CheckKind::Errors,
            label,
            command: probe.command.clone(),
            note: Some(note),
            ..CheckItem::default()
        });
    }
    items.dedup_by(|a, b| a.command == b.command);
    items
}

/// Open the one check question (plan 25 §3.10): store its checks as
/// proposed probes of this set and its lookups, and return it. `None`
/// while one is open, before the study converged, when observing is off,
/// when nothing is wanted, or (after the first) within
/// [`UPDATE_QUESTION_GAP_MS`] of the last one.
pub fn open_check_question(
    ledger: &mut Ledger,
    observe_off: bool,
    now: u64,
) -> Option<CheckQuestion> {
    let u = &ledger.understanding;
    // After a converged study, or the overview from the files alone.
    let studied = u.round.converged_ms > 0 || u.overview.files_only;
    if u.question.is_some() || !studied || observe_off {
        return None;
    }
    let first = u.last_question_ms == 0;
    if !first && now.saturating_sub(u.last_question_ms) < UPDATE_QUESTION_GAP_MS {
        return None;
    }
    let wanted = wanted_checks(ledger, now);
    if wanted.is_empty() {
        return None;
    }
    let qid = check_id(ledger, "q", &format!("{now}"));
    let mut items = Vec::new();
    for mut item in wanted {
        match item.kind {
            CheckKind::Status if !item.key.is_empty() => {
                let Some(probe) = ledger
                    .knowledge
                    .probes
                    .iter_mut()
                    .find(|p| p.id == item.key)
                else {
                    continue;
                };
                probe.set = Some(qid.clone());
            }
            CheckKind::Status => {
                let id = check_id(ledger, "c", &item.command);
                let Some(id) = ledger.knowledge.propose_probe(
                    id,
                    &item.command,
                    &item.label,
                    ProbeStatus::Proposed,
                    now,
                ) else {
                    continue;
                };
                if let Some(probe) = ledger.knowledge.probes.iter_mut().find(|p| p.id == id) {
                    probe.set = Some(qid.clone());
                    probe.part = Some(item.part.clone());
                }
                item.key = id;
            }
            CheckKind::LookupThenStatus => {
                let Some(entry) = ledger.understanding.entry(&item.part) else {
                    continue;
                };
                let Some((key, command, then, _)) = lookup_for(entry) else {
                    continue;
                };
                let id = check_id(ledger, "l", &command);
                ledger.understanding.lookups.push(Lookup {
                    id: id.clone(),
                    part: item.part.clone(),
                    key,
                    command,
                    then: Some(then),
                    question: qid.clone(),
                    ..Lookup::default()
                });
                item.key = id;
            }
            // A target for a part: proposed now, never allowed here.
            CheckKind::Errors if item.key.is_empty() => {
                let proposal = ledger
                    .understanding
                    .parts()
                    .iter()
                    .filter(|p| p.id == item.part)
                    .find_map(|p| match observe(p) {
                        Some(OperateWay::Target(proposal)) => Some(proposal),
                        _ => None,
                    });
                let Some(proposal) = proposal else {
                    continue;
                };
                let Ok(id) = ledger
                    .knowledge
                    .propose_target_for_part(&item.part, proposal, now)
                else {
                    continue;
                };
                if let Some(target) = ledger.knowledge.log_targets.iter_mut().find(|t| t.id == id) {
                    target.set = Some(qid.clone());
                }
                item.key = id;
            }
            CheckKind::Errors => {
                if let Some(target) = ledger
                    .knowledge
                    .log_targets
                    .iter_mut()
                    .find(|t| t.id == item.key)
                {
                    target.set = Some(qid.clone());
                } else if !ledger.knowledge.probes.iter().any(|p| p.id == item.key) {
                    continue;
                }
            }
        }
        items.push(item);
    }
    if items.is_empty() {
        return None;
    }
    let question = CheckQuestion {
        id: qid,
        items,
        asked_ms: now,
        first,
    };
    ledger.understanding.question = Some(question.clone());
    Some(question)
}

/// The owner's answer to the check question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckAnswer {
    Allow,
    NotThese,
}

/// What answering the question did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckOutcome {
    pub allowed: usize,
    pub left_out: usize,
    /// Checks that no longer passed [`validate_probe`] and were denied.
    pub refused: usize,
    /// The code-made line for the thread.
    pub line: String,
}

fn checks(n: usize) -> String {
    if n == 1 {
        "1 check".to_string()
    } else {
        format!("{n} checks")
    }
}

/// Answer the open question `question_id` (plan 25 §3.10): the only way a
/// check becomes allowed, called only from the owner's click. Allow checks
/// every command again; what fails is denied and counted. Left-out items,
/// and every item on "Not these", are denied. `NotFound` for a question
/// that is not the open one.
pub fn answer_checks(
    ledger: &mut Ledger,
    question_id: &str,
    answer: CheckAnswer,
    now: u64,
) -> Result<CheckOutcome, Refusal> {
    if ledger
        .understanding
        .question
        .as_ref()
        .is_none_or(|q| q.id != question_id)
    {
        return Err(Refusal::NotFound);
    }
    let question = ledger.understanding.question.take().unwrap_or_default();
    let mut out = CheckOutcome::default();
    for item in &question.items {
        let allow = answer == CheckAnswer::Allow && !item.left_out;
        if answer == CheckAnswer::Allow && item.left_out {
            out.left_out += 1;
        }
        match item.kind {
            CheckKind::Status => {
                let Some(probe) = ledger
                    .knowledge
                    .probes
                    .iter_mut()
                    .find(|p| p.id == item.key)
                else {
                    continue;
                };
                if !allow {
                    probe.status = ProbeStatus::Denied;
                } else if validate_probe(&probe.command).is_ok() {
                    probe.status = ProbeStatus::Allowed;
                    probe.set = Some(question.id.clone());
                    out.allowed += 1;
                } else {
                    probe.status = ProbeStatus::Denied;
                    out.refused += 1;
                }
            }
            CheckKind::LookupThenStatus => {
                let Some(lookup) = ledger
                    .understanding
                    .lookups
                    .iter_mut()
                    .find(|l| l.id == item.key)
                else {
                    continue;
                };
                if !allow {
                    lookup.done_ms = now;
                } else if validate_probe(&lookup.command).is_ok() {
                    lookup.allowed_ms = now;
                    out.allowed += 1;
                } else {
                    lookup.done_ms = now;
                    out.refused += 1;
                }
            }
            // A log target: allowed only here, by this click, after its
            // command is built and checked again. A paused probe no target
            // can be built from is denied whatever the answer.
            CheckKind::Errors => {
                let knowledge = &mut ledger.knowledge;
                if knowledge.log_targets.iter().any(|t| t.id == item.key) {
                    if !allow {
                        knowledge.deny_target(&item.key);
                    } else if knowledge.allow_target(&item.key, now).is_ok() {
                        out.allowed += 1;
                    } else {
                        out.refused += 1;
                    }
                } else if let Some(probe) = knowledge.probes.iter_mut().find(|p| p.id == item.key) {
                    probe.status = ProbeStatus::Denied;
                }
            }
        }
    }
    ledger.understanding.last_question_ms = now;
    out.line = if out.allowed == 0 {
        "I will not run these checks.".to_string()
    } else if out.left_out > 0 {
        format!(
            "Allowed {} and left out {}.",
            checks(out.allowed),
            out.left_out
        )
    } else {
        format!("Allowed {}.", checks(out.allowed))
    };
    if out.refused > 0 {
        let _ = write!(
            out.line,
            " {} no longer passed the read-only test.",
            out.refused
        );
    }
    Ok(out)
}

/// Take one item out of the open question (plan 25 §3.12): only ever
/// removes, so a chat turn may do it. The change holds the item.
pub fn leave_out(ledger: &mut Ledger, question_id: &str, key: &str) -> Result<Change, Refusal> {
    let question = ledger
        .understanding
        .question
        .as_mut()
        .filter(|q| q.id == question_id)
        .ok_or(Refusal::NotFound)?;
    let item = question
        .items
        .iter_mut()
        .find(|i| i.key == key)
        .ok_or(Refusal::NotFound)?;
    let before = serde_json::to_value(&*item).ok();
    item.left_out = true;
    Ok(Change {
        target: key.to_string(),
        before,
        after: serde_json::to_value(&*item).ok(),
        line: format!("Left out: {}", item.label),
    })
}

/// The lookups allowed and not run yet.
pub fn lookups_due(ledger: &Ledger) -> Vec<Lookup> {
    ledger
        .understanding
        .lookups
        .iter()
        .filter(|l| l.due())
        .cloned()
        .collect()
}

/// A lookup ran (plan 25 §3.10). Its output counts only as exactly one
/// line that passes the charset: then it becomes the part's scope value
/// (from a lookup) and the status check is stored allowed in the lookup's
/// set, once it passes [`validate_probe`]. Anything else leaves the reason
/// for the part's sight. Nothing of the output is kept otherwise.
pub fn finish_lookup(
    ledger: &mut Ledger,
    id: &str,
    exit: Option<i32>,
    output: &str,
    now: u64,
) -> Result<(), String> {
    let Some(at) = ledger.understanding.lookups.iter().position(|l| l.id == id) else {
        return Err("no such lookup".to_string());
    };
    let lookup = ledger.understanding.lookups[at].clone();
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let value = match (exit, lines.as_slice()) {
        (Some(0), [one]) if scope_ok(&lookup.key, one) => Some((*one).to_string()),
        _ => None,
    };
    let what = placeholder(&lookup.key);
    let what = what.trim_matches(|c| c == '<' || c == '>');
    let failed = match (&value, exit, lines.len()) {
        (Some(_), _, _) => None,
        (None, Some(0), 0) => Some(format!(
            "I could not find its {what} (the lookup returned 0 results)"
        )),
        (None, Some(0), 1) => Some(format!(
            "I could not find its {what} (the lookup returned something I cannot use)"
        )),
        (None, Some(0), _) => Some(format!(
            "I could not find its {what} (the lookup returned several results)"
        )),
        (None, _, _) => Some(format!("I could not find its {what} (the lookup failed)")),
    };
    let built = value.as_ref().and_then(|value| {
        let entry = ledger
            .understanding
            .entries
            .iter_mut()
            .find(|e| e.id == lookup.part)?;
        let part = entry.part.as_mut()?;
        part.scope.insert(
            lookup.key.clone(),
            ScopeValue {
                value: value.clone(),
                from: ScopeFrom::Lookup { at_ms: now },
            },
        );
        let command = lookup
            .then
            .as_ref()?
            .replace(&placeholder(&lookup.key), value);
        let label = status_check(entry).map(|(_, label)| label)?;
        validate_probe(&command).ok()?;
        Some((command, label))
    });
    {
        let l = &mut ledger.understanding.lookups[at];
        l.done_ms = now;
        l.failed = failed.clone().or_else(|| {
            (value.is_some() && built.is_none())
                .then(|| "its check no longer passed the read-only test".to_string())
        });
    }
    let Some((command, label)) = built else {
        return Err(ledger.understanding.lookups[at]
            .failed
            .clone()
            .unwrap_or_default());
    };
    let probe_id = check_id(ledger, "c", &command);
    let stored =
        ledger
            .knowledge
            .propose_probe(probe_id, &command, &label, ProbeStatus::Allowed, now);
    if let Some(probe) = stored
        .as_ref()
        .and_then(|id| ledger.knowledge.probes.iter_mut().find(|p| &p.id == id))
    {
        probe.set = Some(lookup.question.clone());
        probe.part = Some(lookup.part.clone());
    }
    Ok(())
}

impl Ledger {
    /// The developer says entry `id` is wrong (plan 25 §3.12): it goes,
    /// recorded as rejected, and what was built from its part with it:
    /// its items leave the open question, its allowed checks are paused,
    /// its pending lookups dropped.
    pub fn wrong_entry(&mut self, id: &str, by: Origin, now: u64) -> Result<Change, Refusal> {
        let change = self.understanding.forget_entry(id, by, now)?;
        self.take_out_built_from(id, |_| true);
        Ok(change)
    }

    /// The Undo of [`Self::wrong_entry`]: the entry is back, and exactly
    /// the checks paused because it was called wrong run again. Nothing
    /// taken out of a question is put back; the next question asks again.
    pub fn restore_entry(&mut self, entry: Entry, now: u64) -> Result<Change, Refusal> {
        let id = entry.id.clone();
        let change = self.understanding.restore_entry(entry, now)?;
        for probe in &mut self.knowledge.probes {
            if probe.part.as_deref() == Some(id.as_str())
                && probe.paused.as_deref() == Some(PART_WRONG_PAUSED)
            {
                probe.paused = None;
            }
        }
        Ok(change)
    }

    /// The Undo of a note the developer gave in the chat (plan 25 §3.12).
    /// `noted` is the entry as the note left it; `before` the entry it
    /// merged into, if any. With `before` the entry is put back, and when
    /// that takes scope values away, the part's open items leave the
    /// question and allowed checks holding one of those values are paused.
    /// Without, the developer's entry goes and what was built from its
    /// part as for [`Self::wrong_entry`]. No rejection is recorded.
    /// `WrongState` when the entry changed since the note.
    pub fn unnote_entry(
        &mut self,
        noted: &Entry,
        before: Option<Entry>,
        _now: u64,
    ) -> Result<Change, Refusal> {
        let id = noted.id.clone();
        let at = self
            .understanding
            .entries
            .iter()
            .position(|e| e.id == id)
            .ok_or(Refusal::NotFound)?;
        if self.understanding.entries[at] != *noted {
            return Err(Refusal::WrongState);
        }
        let scope = |e: &Entry| e.part.as_ref().map(|p| p.scope.clone()).unwrap_or_default();
        let line = format!("Took back: {}", noted.text);
        let after = match before {
            Some(before) => {
                if before.id != id {
                    return Err(Refusal::Invalid);
                }
                let (now_scope, then_scope) = (scope(noted), scope(&before));
                self.understanding.entries[at] = before.clone();
                if now_scope != then_scope {
                    let added: Vec<String> = now_scope
                        .iter()
                        .filter(|(k, v)| then_scope.get(*k).is_none_or(|t| t.value != v.value))
                        .map(|(_, v)| v.value.clone())
                        .collect();
                    self.take_out_built_from(&id, |command| {
                        added
                            .iter()
                            .any(|v| command.split_whitespace().any(|w| w.contains(v.as_str())))
                    });
                }
                Some(json(&before))
            }
            None => {
                if !noted.origin.is_developers() {
                    return Err(Refusal::Protected);
                }
                self.understanding.entries.remove(at);
                self.take_out_built_from(&id, |_| true);
                None
            }
        };
        Ok(Change {
            target: id,
            before: Some(json(noted)),
            after,
            line,
        })
    }

    /// What was built from part `id`: its items leave the open question
    /// (their proposed checks with them: nothing was asked about it), its
    /// pending lookups go, and its allowed checks whose command `pause`
    /// picks are paused as built from something wrong.
    fn take_out_built_from(&mut self, id: &str, pause: impl Fn(&str) -> bool) {
        let mut asked: Vec<String> = Vec::new();
        if let Some(question) = &mut self.understanding.question {
            question.items.retain(|item| {
                let built = item.part == id;
                if built {
                    asked.push(item.key.clone());
                }
                !built
            });
            if question.items.is_empty() {
                self.understanding.question = None;
            }
        }
        self.knowledge
            .probes
            .retain(|p| !(asked.contains(&p.id) && p.status == ProbeStatus::Proposed));
        self.understanding
            .lookups
            .retain(|l| !(l.part == id && l.done_ms == 0));
        for probe in &mut self.knowledge.probes {
            if probe.part.as_deref() == Some(id)
                && probe.status == ProbeStatus::Allowed
                && probe.paused.is_none()
                && pause(&probe.command)
            {
                probe.paused = Some(PART_WRONG_PAUSED.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests;
