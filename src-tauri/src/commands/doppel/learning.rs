//! What doppel learns from, captured where it happens (plan 70, L1): the
//! developer's clicks on what doppel showed, and what doppel or an agent
//! did on its own, kept as episodes (`raum_core::doppel::learning`). Typed
//! prompts are not captured here: the journal keeps them with their author,
//! and messages to doppel stay in the thread.
//!
//! And the reflection that learns from them (L3): what it is shown, when it
//! is due, and how what it proposes is applied.

use std::collections::HashMap;
use std::path::Path;

use raum_core::agent::AgentKind;
use raum_core::config::TrackedSession;
use raum_core::doppel::effects::VerdictKind;
use raum_core::doppel::harness::{HeadlessHarness, harness_for};
use raum_core::doppel::instructions::{InstructionTarget, instruction_target};
use raum_core::doppel::learning::{self, Shown};
use raum_core::doppel::{
    Actor, DoppelStore, Episode, EpisodeKind, HeadlessMode, HeadlessOutput, HeadlessSpec, Ledger,
    REFLECT_CLICKS_SHOWN, REFLECT_PROMPTS_SHOWN, REFLECT_SAID_SHOWN, REFLECT_SYSTEM_PROMPT,
    ReflectInput, RunOutcome, RunRecord, SaidLine, ThreadRole, build_reflect_prompt,
    default_observer_model, headless_spec, reflect_ops_schema,
};
use raum_core::doppel::{Cited, ConventionState, ThreadMessage, redact_text};
use raum_core::harness::ModelOverride;
use serde::Serialize;
use tauri::{AppHandle, Manager, Runtime};
use tracing::{info, warn};

use super::DoppelService;
use super::service::{Job, RunSkip, now_ms, resolve_observer_harness};
use super::watch::local_utc_offset;
use crate::state::AppHandleState;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// How far back a reflection reads what the developer typed to their
/// agents, and their clicks.
const REFLECT_PROMPTS_MS: u64 = 30 * DAY_MS;
const REFLECT_CLICKS_MS: u64 = 60 * DAY_MS;
/// How far back typed prompts say which agents the developer uses here.
const IN_USE_MS: u64 = 60 * DAY_MS;
/// Typed prompts read for that, at most.
const IN_USE_PROMPTS: usize = 500;
/// Rows counted per kind to tell whether a reflection is due: more than
/// the most the rule asks for.
const DUE_COUNTED: usize = 16;

#[cfg(test)]
mod tests;

/// A quote shown for one cited thing, at most.
const CITED_TEXT_CHARS: usize = 120;

/// One thing a line or a lesson rests on, as "Show what you typed" lists
/// it: the developer's own words, redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CitedView {
    /// `P12`, `S3`, `E40`.
    pub id: String,
    /// 0 when the row is no longer kept.
    pub at_ms: u64,
    /// `prompt`, `message` or `click`.
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<AgentKind>,
    /// "(no longer kept)" when the row aged out.
    pub text: String,
}

/// What `cited` rests on, read back from the journal, the thread and the
/// episodes of `slug`.
pub(super) fn cited_views(store: &DoppelStore, slug: &str, cited: &[Cited]) -> Vec<CitedView> {
    let seqs: Vec<u64> = cited
        .iter()
        .filter_map(|c| match c {
            Cited::Prompt(seq) => Some(*seq),
            _ => None,
        })
        .collect();
    let prompts = store.journal_by_seq(slug, &seqs);
    let ids: Vec<i64> = cited
        .iter()
        .filter_map(|c| match c {
            Cited::Episode(id) => Some(*id),
            _ => None,
        })
        .collect();
    let episodes = store.episodes_by_id(slug, &ids);
    let quote = |text: &str| {
        let text = redact_text(text.split_whitespace().collect::<Vec<_>>().join(" ").trim());
        if text.chars().count() <= CITED_TEXT_CHARS {
            text
        } else {
            let mut out: String = text.chars().take(CITED_TEXT_CHARS - 1).collect();
            out.push('…');
            out
        }
    };
    let gone = || "(no longer kept)".to_string();
    cited
        .iter()
        .map(|c| {
            let (at_ms, kind, harness, text) = match c {
                Cited::Prompt(seq) => match prompts.iter().find(|p| p.seq == *seq) {
                    Some(p) => (p.at_ms, "prompt", p.harness, quote(&p.text)),
                    None => (0, "prompt", None, gone()),
                },
                Cited::Said(seq) => match store.thread_message(slug, *seq) {
                    Some(m) if m.role == ThreadRole::User => {
                        (m.at_ms, "message", None, quote(&m.text))
                    }
                    _ => (0, "message", None, gone()),
                },
                Cited::Episode(id) => match episodes.iter().find(|e| e.id == *id) {
                    Some(e) => (e.at_ms, "click", None, quote(&e.text)),
                    None => (0, "click", None, gone()),
                },
            };
            CitedView {
                id: c.to_string(),
                at_ms,
                kind,
                harness,
                text,
            }
        })
        .collect()
}

/// What doppel learned and wrote down in `slug` so far: the developer's
/// Forget clicks from the episodes, the changes from the chat since the
/// first weekly message.
pub(super) fn learning_counts(
    svc: &DoppelService,
    slug: &str,
    ledger: &raum_core::doppel::Ledger,
) -> learning::LearningCounts {
    let deleted = svc
        .store()
        .episodes_since(slug, 0, &[EpisodeKind::Click], 10_000)
        .iter()
        .filter(|e| e.verdict.as_deref() == Some("forget") && e.actor == Actor::Developer)
        .count();
    let receipts = svc.store().effect_counts(slug, ledger.first_weekly_ms);
    learning::counts(ledger, u32::try_from(deleted).unwrap_or(u32::MAX), receipts)
}

/// How many typed prompts are read to count the sessions after a merge.
const SESSIONS_AFTER_PROMPTS: usize = 2_000;

/// Count, for each line merged in the last two weeks, the sessions the
/// developer typed in since (code only; plan 70 L7).
pub(super) fn count_sessions_after(svc: &DoppelService, slug: &str, now: u64) {
    for (id, merged_at) in learning::counting_sessions(&svc.ledger(slug), now) {
        let prompts = svc
            .store()
            .typed_prompts_since(slug, merged_at, SESSIONS_AFTER_PROMPTS);
        let sessions = learning::sessions_after(&prompts, merged_at);
        svc.mutate(slug, |ledger, _| {
            learning::note_sessions_after(ledger, &id, sessions)
        });
    }
}

/// Before a reflection (plan 70 L7): count the sessions since each recent
/// merge, and mark a merged line that is gone from the default branch
/// again as taken out. Blocking (git).
pub(super) fn prove_conventions(svc: &DoppelService, slug: &str, root: &Path, now: u64) {
    count_sessions_after(svc, slug, now);
    let merged: Vec<_> = svc
        .ledger(slug)
        .conventions
        .into_iter()
        .filter(|c| c.state == ConventionState::Merged && c.developer.is_none())
        .collect();
    if merged.is_empty() {
        return;
    }
    let default = crate::commands::github::review_gate::default_branch(&root.to_string_lossy());
    for c in merged {
        let base = c
            .destination
            .as_ref()
            .map_or(default.as_str(), |d| d.base.as_str());
        if super::convention::line_gone(root, base, &c.target, &c.line) == Some(true) {
            info!(project = slug, convention = %c.id, "doppel: a line written down was taken out");
            svc.mutate(slug, |ledger, _| learning::mark_reverted(ledger, &c.id));
        }
    }
}

/// Post the weekly message when it is due ([`learning::WEEKLY_MS`] after
/// the last) and something changed; code only. Returns whether one was
/// posted.
pub(super) fn post_weekly(svc: &DoppelService, slug: &str, now: u64) -> bool {
    if now.saturating_sub(svc.ledger(slug).last_weekly_ms) < learning::WEEKLY_MS {
        return false;
    }
    count_sessions_after(svc, slug, now);
    let ledger = svc.ledger(slug);
    let since = ledger
        .last_weekly_ms
        .max(now.saturating_sub(learning::WEEKLY_MS));
    let first = if ledger.first_weekly_ms == 0 {
        now
    } else {
        ledger.first_weekly_ms
    };
    let counts = learning_counts(svc, slug, &ledger);
    let offset = local_utc_offset() / 60;
    let cited: Vec<Cited> = ledger
        .lessons
        .iter()
        .flat_map(|l| l.evidence.iter().chain(&l.against).copied())
        .collect();
    let times: HashMap<Cited, u64> = cited_views(svc.store(), slug, &cited)
        .into_iter()
        .zip(cited.iter().copied())
        .filter(|(v, _)| v.at_ms > 0)
        .map(|(v, c)| (c, v.at_ms))
        .collect();
    let day = |at: u64| {
        raum_core::usage::time::short_day_label(
            i64::try_from(at).unwrap_or(i64::MAX),
            i64::try_from(now).unwrap_or(i64::MAX),
            offset,
        )
    };
    let entry = learning::weekly_entry(&ledger, since, &counts, &|c| times.get(&c).copied(), &day);
    svc.mutate(slug, |ledger, _| {
        ledger.last_weekly_ms = now;
        if entry.is_some() {
            ledger.first_weekly_ms = first;
        }
        true
    });
    let Some(entry) = entry else {
        return false;
    };
    svc.post_message(
        slug,
        ThreadMessage {
            at_ms: now,
            role: ThreadRole::Doppel,
            text: entry.text,
            lesson_ids: entry.lesson_ids,
            convention_ids: entry.convention_ids,
            ..ThreadMessage::default()
        },
    );
    true
}

/// The developer's Keep on lesson `id` (the weekly message's menu): it is
/// confirmed and kept, and the click is learned from. `false` when there is
/// no such lesson.
pub(super) fn keep_lesson(svc: &DoppelService, slug: &str, id: &str) -> bool {
    let mut text = None;
    svc.mutate(slug, |ledger, now| {
        text = ledger
            .lessons
            .iter()
            .find(|l| l.id == id)
            .map(|l| l.text.clone());
        learning::keep_lesson(ledger, id, now)
    });
    match text {
        Some(text) => {
            clicked(svc, slug, id, &text, "keep");
            true
        }
        None => false,
    }
}

/// What lesson `id` rests on, for "Show what this is based on".
pub(super) fn lesson_evidence(svc: &DoppelService, slug: &str, id: &str) -> Vec<CitedView> {
    svc.ledger(slug)
        .lessons
        .iter()
        .find(|l| l.id == id)
        .map(|l| cited_views(svc.store(), slug, &l.evidence))
        .unwrap_or_default()
}

/// The developer's answer to the proposed line `id`, from its question's
/// Allow or Not this one (never from a model): kept as a click, and the
/// sentence the chat shows.
pub(super) fn answer_convention(
    svc: &DoppelService,
    slug: &str,
    id: &str,
    allow: bool,
) -> Result<(String, raum_core::doppel::Convention), String> {
    let mut answered = None;
    svc.mutate(slug, |ledger, now| {
        answered = Some(learning::answer_convention(ledger, id, allow, now));
        matches!(answered, Some(Ok(_)))
    });
    let convention = match answered {
        Some(Ok(c)) => c,
        Some(Err(_)) | None => {
            return Err("That line is no longer waiting for an answer.".to_string());
        }
    };
    clicked(
        svc,
        slug,
        &format!("C{}", convention.id),
        &convention.line,
        if allow { "allow" } else { "deny" },
    );
    let said = if allow {
        format!(
            "I'll add it to {} and open a pull request once it is checked.",
            convention.target
        )
    } else {
        "I won't ask about this line again.".to_string()
    };
    Ok((said, convention))
}

/// Keep `episode`. A failure is logged and never stands in the way of what
/// the click or the act did.
pub(super) fn record(svc: &DoppelService, slug: &str, episode: Option<Episode>) {
    let Some(episode) = episode else {
        return;
    };
    if let Err(e) = svc.store().append_episode(slug, &episode) {
        warn!(project = slug, error = %e, "doppel: episode not kept");
    }
}

/// Apply the developer's click on card `id` to the ledger with `change`
/// and, when it changed something, keep the click as `verdict`. Returns
/// whether `change` changed something.
pub(super) fn clicked_card(
    svc: &DoppelService,
    slug: &str,
    id: &str,
    verdict: &str,
    change: impl FnOnce(&mut Ledger, u64) -> bool,
) -> bool {
    let mut episode = None;
    svc.mutate(slug, |ledger, now| {
        let did = change(ledger, now);
        if did {
            episode = Some(learning::click_on_card(ledger, id, verdict, now));
        }
        did
    });
    let changed = episode.is_some();
    record(svc, slug, episode);
    changed
}

/// The developer clicked `verdict` on card `id`, a click that changes
/// nothing in the ledger by itself (starting a fix). Nothing is kept for a
/// card that is gone.
pub(super) fn clicked_on_card(svc: &DoppelService, slug: &str, id: &str, verdict: &str) {
    let ledger = svc.ledger(slug);
    if ledger.items.iter().any(|i| i.id == id) {
        let episode = learning::click_on_card(&ledger, id, verdict, now_ms());
        record(svc, slug, Some(episode));
    }
}

/// The developer clicked `verdict` on something that is not a card: a
/// question doppel asked, a check, a permission, a lesson.
pub(super) fn clicked(svc: &DoppelService, slug: &str, subject: &str, text: &str, verdict: &str) {
    let episode = learning::click(subject, text, verdict, now_ms());
    record(svc, slug, Some(episode));
}

/// doppel, or an agent session, acted on card `id` on its own.
pub(super) fn acted_on_card(
    svc: &DoppelService,
    slug: &str,
    id: &str,
    actor: Actor,
    verdict: &str,
    session: Option<&str>,
) {
    let episode = learning::act_on_card(&svc.ledger(slug), id, actor, verdict, session, now_ms());
    record(svc, slug, Some(episode));
}

/// doppel did something on its own that is not about a card.
pub(super) fn acted(svc: &DoppelService, slug: &str, subject: &str, text: &str, verdict: &str) {
    let episode = learning::act(subject, text, verdict, now_ms());
    record(svc, slug, Some(episode));
}

/// What a reflection on `slug` is shown, read from the store: the prompts
/// the developer typed in the last 30 days, what they wrote to doppel since
/// it last thought things over (each with the message it answers and the
/// verdict the chat made of it), and their clicks of the last 60 days. The
/// first is what its ops may cite, the second how the messages are shown.
pub(super) fn reflect_input(
    store: &DoppelStore,
    slug: &str,
    ledger: &Ledger,
    now: u64,
) -> (Shown, Vec<SaidLine>) {
    let mut prompts = store.typed_prompts_since(
        slug,
        now.saturating_sub(REFLECT_PROMPTS_MS),
        REFLECT_PROMPTS_SHOWN,
    );
    prompts.reverse();
    let messages = store.read_by_role(
        slug,
        ThreadRole::User,
        ledger.last_reflect_ms,
        REFLECT_SAID_SHOWN,
    );
    let verdicts = store.verdicts_since(slug, ledger.last_reflect_ms);
    let said = learning::said_lines(&messages, &verdicts, |seq| {
        store.thread_message(slug, seq).map(|m| m.text)
    });
    let mut episodes: Vec<Episode> = store
        .episodes_since(
            slug,
            now.saturating_sub(REFLECT_CLICKS_MS),
            &[EpisodeKind::Click],
            REFLECT_CLICKS_SHOWN,
        )
        .into_iter()
        .filter(|e| e.actor == Actor::Developer)
        .collect();
    episodes.reverse();
    let shown = Shown {
        prompts,
        said: messages,
        episodes,
        target: None,
    };
    (shown, said)
}

/// The agents the developer uses in `slug`: the harness of every session of
/// the project raum keeps, and of every prompt they typed in the last 60
/// days; the project's default harness when there is neither.
pub(super) fn harnesses_in_use(
    store: &DoppelStore,
    slug: &str,
    sessions: &[TrackedSession],
    default: Option<AgentKind>,
    now: u64,
) -> Vec<&'static dyn HeadlessHarness> {
    let mut kinds: Vec<AgentKind> = Vec::new();
    let typed = store.typed_prompts_since(slug, now.saturating_sub(IN_USE_MS), IN_USE_PROMPTS);
    let from_sessions = sessions
        .iter()
        .filter(|s| s.project_slug.as_deref() == Some(slug))
        .map(|s| s.kind);
    for kind in from_sessions.chain(typed.iter().filter_map(|p| p.harness)) {
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    if kinds.is_empty() {
        kinds.extend(default);
    }
    kinds.into_iter().filter_map(harness_for).collect()
}

/// Where a line the developer keeps telling their agents in `slug` would be
/// written down (`instructions::instruction_target`).
pub(super) fn target_for(
    store: &DoppelStore,
    slug: &str,
    root: &Path,
    sessions: &[TrackedSession],
    default: Option<AgentKind>,
    now: u64,
) -> InstructionTarget {
    instruction_target(root, &harnesses_in_use(store, slug, sessions, default, now))
}

/// Whether a reflection on `slug` is due (`learning::reflection_due`):
/// counted from what the developer did since the last one, and whether
/// they corrected doppel in that time.
pub(super) fn reflection_due(svc: &DoppelService, slug: &str, now: u64) -> bool {
    let ledger = svc.ledger(slug);
    if now < ledger.reflect_retry_at_ms {
        return false;
    }
    let since = ledger.last_reflect_ms;
    let store = svc.store();
    let did = store.typed_prompts_since(slug, since, DUE_COUNTED).len()
        + store
            .read_by_role(slug, ThreadRole::User, since, DUE_COUNTED)
            .len()
        + store
            .episodes_since(slug, since, &[EpisodeKind::Click], DUE_COUNTED)
            .iter()
            .filter(|e| e.actor == Actor::Developer)
            .count();
    let corrected = store
        .verdicts_since(slug, since)
        .iter()
        .any(|v| v.verdict == VerdictKind::Corrected);
    learning::reflection_due(&ledger, did, corrected, now)
}

/// The reflection's run: a digest, so no tools and nothing to read, in its
/// own empty directory. `None` when the harness cannot run headless.
pub(super) fn reflect_spec(
    harness: AgentKind,
    model: Option<&ModelOverride>,
    prompt: &str,
    scratch: &Path,
) -> Option<HeadlessSpec> {
    headless_spec(
        harness,
        HeadlessMode::Digest {
            schema: &reflect_ops_schema(),
        },
        model,
        REFLECT_SYSTEM_PROMPT,
        prompt,
        scratch,
        scratch,
    )
}

/// Everything a reflection on `slug` needs before it runs (blocking): the
/// job, and what it was shown, which its ops are checked against.
pub(super) fn plan_reflect<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: &str,
) -> Result<(Job, Shown), RunSkip> {
    let state: tauri::State<'_, AppHandleState> = app.state();
    let (cfg, project) = {
        let store = state.config_store.lock().map_err(|_| RunSkip::Disabled)?;
        let cfg = super::config_for_project(&store, slug);
        let project = store
            .effective_project(slug)
            .ok()
            .flatten()
            .ok_or(RunSkip::UnknownProject)?;
        (cfg, project)
    };
    if !cfg.enabled {
        return Err(RunSkip::Disabled);
    }
    if svc.is_running(slug) {
        return Err(RunSkip::AlreadyRunning);
    }
    let harness =
        resolve_observer_harness(&cfg, project.agent_defaults.default).ok_or(RunSkip::NoHarness)?;
    let model = cfg
        .model_for(harness)
        .cloned()
        .or_else(|| default_observer_model(harness));
    let now = now_ms();
    prove_conventions(svc, slug, &project.root_path, now);
    let ledger = svc.ledger(slug);
    let (mut shown, said) = reflect_input(svc.store(), slug, &ledger, now);
    let sessions: Vec<TrackedSession> = state
        .config_store
        .lock()
        .ok()
        .and_then(|store| store.read_sessions().ok())
        .map(|s| s.sessions)
        .unwrap_or_default();
    shown.target = Some(target_for(
        svc.store(),
        slug,
        &project.root_path,
        &sessions,
        project.agent_defaults.default,
        now,
    ));
    let prompt = build_reflect_prompt(&ReflectInput {
        project: &project.name,
        ledger: &ledger,
        prompts: &shown.prompts,
        said: &said,
        episodes: &shown.episodes,
        target: shown.target.as_ref(),
        now_ms: now,
        offset_min: local_utc_offset() / 60,
    });
    let scratch = svc.run_dir(slug);
    let spec =
        reflect_spec(harness, model.as_ref(), &prompt, &scratch).ok_or(RunSkip::NoHarness)?;
    Ok((
        Job {
            harness,
            spec,
            scratch,
        },
        shown,
    ))
}

/// A reflection ended (blocking): what it proposed is checked against what
/// it was `shown` and applied to the lessons, and the run is recorded. Only
/// a run that worked counts as having thought things over; a failure is
/// retried in hours. Nothing is said in the chat: what it learned shows
/// where lessons are shown.
pub(super) fn settle_reflection(
    svc: &DoppelService,
    slug: &str,
    result: Result<HeadlessOutput, String>,
    shown: &Shown,
    mut record: RunRecord,
) {
    svc.mutate(slug, |ledger, now| {
        ledger.finish_reflection(result.is_ok(), now);
        match &result {
            Ok(out) => {
                let report = learning::apply_learning_ops(ledger, &out.ops, shown, now);
                record.outcome = if report.changed_anything() {
                    RunOutcome::Changed
                } else {
                    RunOutcome::Nothing
                };
                info!(project = %slug, ?report, "doppel: reflection finished");
            }
            Err(e) => {
                warn!(project = %slug, error = %e, "doppel: reflection failed");
                record.outcome = RunOutcome::Failed;
                record.error = Some(e.clone());
            }
        }
        ledger.record_run(std::mem::take(&mut record));
        true
    });
}
