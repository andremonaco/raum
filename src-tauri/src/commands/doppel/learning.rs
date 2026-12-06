//! What doppel learns from, captured where it happens (plan 70, L1): the
//! developer's clicks on what doppel showed, and what doppel or an agent
//! did on its own, kept as episodes (`raum_core::doppel::learning`). Typed
//! prompts are not captured here: the journal keeps them with their author,
//! and messages to doppel stay in the thread.
//!
//! And the reflection that learns from them (L3): what it is shown, when it
//! is due, and how what it proposes is applied.

use std::path::Path;

use raum_core::agent::AgentKind;
use raum_core::doppel::effects::VerdictKind;
use raum_core::doppel::learning::{self, Shown};
use raum_core::doppel::{
    Actor, DoppelStore, Episode, EpisodeKind, HeadlessMode, HeadlessOutput, HeadlessSpec, Ledger,
    REFLECT_CLICKS_SHOWN, REFLECT_PROMPTS_SHOWN, REFLECT_SAID_SHOWN, REFLECT_SYSTEM_PROMPT,
    ReflectInput, RunOutcome, RunRecord, SaidLine, ThreadRole, build_reflect_prompt,
    default_observer_model, headless_spec, reflect_ops_schema,
};
use raum_core::harness::ModelOverride;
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
/// Rows counted per kind to tell whether a reflection is due: more than
/// the most the rule asks for.
const DUE_COUNTED: usize = 16;

#[cfg(test)]
mod tests;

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
    };
    (shown, said)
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
    let ledger = svc.ledger(slug);
    let (shown, said) = reflect_input(svc.store(), slug, &ledger, now);
    let prompt = build_reflect_prompt(&ReflectInput {
        project: &project.name,
        ledger: &ledger,
        prompts: &shown.prompts,
        said: &said,
        episodes: &shown.episodes,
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
