//! Learned responsibilities and reply detail in the app
//! (enable-proactive-doppel, tasks 4.1–4.7). The rules are
//! `raum_core::doppel::workflow` and `raum_core::doppel::learning`; the
//! records `DoppelStore::workflow_*`. Here they meet the heartbeat, the
//! investigation, the picker and the chat:
//!
//! 1. **Observe** ([`observe`]): after the beat's conditions are synced,
//!    each live default-branch CI condition is bound to the workflow and
//!    run the watch read (`WatchReport::ci`).
//! 2. **Learn** ([`investigation_finished`]): an investigation the owner
//!    started on such a failure's card, that ended in a decision, is one
//!    example, linked by ids.
//! 3. **Ask** ([`evaluate`]): three examples of one workflow, where
//!    investigations already run on their own in Test and none of those
//!    failures was investigated on doppel's own, make one question in the
//!    chat, written by code. Only the owner's click answers it ([`answer`]).
//! 4. **Act** ([`candidates`], [`check`], [`start`]): an accepted
//!    responsibility puts each later failure of its workflow on the shared
//!    picker as due work. Right before it starts, the current settings and
//!    whatever already covers the failure decide (`workflow::decide`): one
//!    read-only investigation, one Investigate click left with the owner
//!    (Ask), or nothing (Off, followed, turned down). One run per failure
//!    and responsibility, ever. The decision goes on the failure; no fix
//!    starts from it ([`holds_fix`]), and the failure stays open until CI
//!    passes.
//! 5. **Reply detail** ([`reply_directive`], [`change_reply`]): the owner's
//!    own remarks in a project settle how detailed doppel's replies are
//!    there; only the owner's choice of [`ReplyDetail`] can apply to every
//!    project, and nothing else travels with it.

use std::collections::BTreeSet;

use raum_core::config::{Autonomy, DoppelConfig};
use raum_core::doppel::duty::DutyKind;
use raum_core::doppel::effects::looks_pasted;
use raum_core::doppel::learning::{
    LocalKind, LocalReply, ReplyChoice, ReplyDetail, ReplySource, effective_reply, local_reply,
    share_suggestion,
};
use raum_core::doppel::select::Candidate;
use raum_core::doppel::workflow::{
    self as wf, Answered, Dispatch, DispatchFacts, EXAMPLE_WINDOW_MS, Example, Incident,
    Investigation, OfferCheck, OwnerRequest, Responsibility, ResponsibilityAction, RunState,
    Status, Transition, Wording, WorkflowRun,
};
use raum_core::doppel::{
    ActivityKind, Actor, Cited, DoppelItem, DoppelStore, Duty, DutyFilter, Effect, EffectState,
    EpisodeKind, EscalationMode, Ledger, MessageEffect, ThreadMessage, ThreadRole, WATCH_CI,
    WATCH_SESSIONS,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Runtime, State};
use tracing::{debug, info, warn};

use super::DoppelService;
use super::duties::work::{ProjectBudget, StepCheck};
use super::learning::{CitedView, cited_views, clicked, reply_requests_in};
use super::service::{Research, now_ms, runs_today};
use super::watch::{WatchReport, local_utc_offset};
use crate::state::AppHandleState;

#[cfg(test)]
mod tests;

/// Rows read per kind when gathering the owner's requests.
const EPISODES_READ: usize = 5000;
const MESSAGES_READ: usize = 2000;
/// Research runs whose cost makes the typical one in a question.
const COST_SAMPLE: usize = 10;

/// Why a responsibility's run did not investigate, for the record.
const OFF: &str = "investigations are switched off here";
const LEFT: &str = "you turned this report down before";
const FAILED: &str = "the investigation did not finish; it is yours to start again";

// ---- 1. Observe ------------------------------------------------------------

/// Bind the incidents this beat's CI poll can tell apart, and close those
/// whose condition closed. Call after `duty::condition::sync_conditions`
/// wrote the conditions of the same report (`duties::follow`). Returns
/// whether anything was written.
pub(super) fn observe(store: &DoppelStore, slug: &str, report: &WatchReport, now: u64) -> bool {
    let conditions: Vec<Duty> = store
        .duties(slug, DutyFilter::All)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Condition && wf::is_branch_key(&d.subject))
        .collect();
    let incidents = store.workflow_incidents(slug);
    let capture_since = if report.ci.is_some() {
        match store.workflow_capture_since(slug, now) {
            Ok(at) => at,
            Err(e) => {
                warn!(project = slug, error = %e, "doppel: workflow identities not recorded");
                return false;
            }
        }
    } else {
        // Nothing is bound without an observation; closes need no date.
        u64::MAX
    };
    let changes = wf::sync_incidents(
        report.ci.as_ref(),
        &conditions,
        &incidents,
        capture_since,
        now,
    );
    if changes.is_empty() && report.ci.is_none() {
        return false;
    }
    match store.workflow_apply_incidents(slug, &changes, now) {
        Ok(written) => written > 0,
        Err(e) => {
            warn!(project = slug, error = %e, "doppel: workflow incidents not saved");
            false
        }
    }
}

// ---- 2. Learn --------------------------------------------------------------

/// An investigation of card `item_id` ended: after its decision was
/// recorded (`ok`), or after it failed. One a responsibility started is
/// settled: its failure's condition says what was found and that nothing is
/// fixed, and a failed one leaves one Investigate click with the owner. One
/// the owner started may be an example. Returns whether anything was
/// written. Call from `DoppelService::research` after `record_decision` (or
/// after the failure was posted).
pub(super) fn investigation_finished(
    svc: &DoppelService,
    slug: &str,
    item_id: &str,
    manual: bool,
    ok: bool,
    now: u64,
) -> bool {
    let store = svc.store();
    let decision = if ok {
        newest_decision(
            store,
            slug,
            item_id,
            now.saturating_sub(24 * 60 * 60 * 1000),
        )
    } else {
        None
    };
    let runs = store.workflow_runs(slug);
    if let Some(run) = runs
        .iter()
        .find(|r| r.state == RunState::Started && r.item_id.as_deref() == Some(item_id))
    {
        return settle_run(
            svc,
            slug,
            &run.responsibility_id,
            &run.incident_id,
            decision.as_ref().ok_or(FAILED),
            now,
        );
    }
    if !manual || !ok {
        return false;
    }
    let ledger = svc.ledger(slug);
    let Some(item) = ledger.items.iter().find(|i| i.id == item_id) else {
        return false;
    };
    let since = now.saturating_sub(EXAMPLE_WINDOW_MS);
    let incidents = store.workflow_incidents(slug);
    let requests = owner_requests(store, slug, item_id, since);
    let made = wf::example_for(&Investigation {
        item,
        manual,
        incidents: &incidents,
        decision: decision.as_ref(),
        requests: &requests,
        now_ms: now,
    });
    match made {
        Ok(example) => store
            .workflow_record_example(slug, &example)
            .unwrap_or_else(|e| {
                warn!(project = slug, error = %e, "doppel: workflow example not kept");
                false
            }),
        Err(why) => {
            debug!(
                project = slug,
                item = item_id,
                ?why,
                "doppel: no workflow example"
            );
            false
        }
    }
}

/// The newest decision duty of card `item_id` opened since the given time.
fn newest_decision(store: &DoppelStore, slug: &str, item_id: &str, since: u64) -> Option<Duty> {
    store
        .duties(slug, DutyFilter::TouchedSince(since))
        .into_iter()
        .filter(|d| {
            d.kind == DutyKind::Decision
                && d.created_at_ms >= since
                && d.item_id.as_deref() == Some(item_id)
        })
        .max_by(|a, b| (a.created_at_ms, &a.id).cmp(&(b.created_at_ms, &b.id)))
}

/// The owner's own requests to investigate card `item_id` since `since`:
/// their clicks on it, and starts their own typed words applied without a
/// click. A start doppel made, a pasted message, one to every project, or
/// one that waited for a click is none.
fn owner_requests(store: &DoppelStore, slug: &str, item_id: &str, since: u64) -> Vec<OwnerRequest> {
    let mut out: Vec<OwnerRequest> = store
        .episodes_since(slug, since, &[EpisodeKind::Click], EPISODES_READ)
        .into_iter()
        .filter(|e| {
            e.actor == Actor::Developer
                && e.subject.as_deref() == Some(item_id)
                && e.verdict.as_deref() == Some("research")
        })
        .map(|e| OwnerRequest {
            cited: Cited::Episode(e.id),
            at_ms: e.at_ms,
        })
        .collect();
    out.extend(
        chat_starts(store, slug, since)
            .into_iter()
            .filter(|(e, _)| e.state == EffectState::Applied && start_of(e) == Some(item_id))
            .map(|(e, m)| OwnerRequest {
                cited: Cited::Said(e.message_seq),
                at_ms: m.at_ms,
            }),
    );
    out
}

/// Investigations the owner's own words asked for in the chat since
/// `since`, each with its message: not pasted, written to this project, and
/// applied without waiting for a click (`asked`).
fn chat_starts(store: &DoppelStore, slug: &str, since: u64) -> Vec<(MessageEffect, ThreadMessage)> {
    let said: Vec<ThreadMessage> = store
        .read_by_role(slug, ThreadRole::User, since, MESSAGES_READ)
        .into_iter()
        .filter(|m| m.scope.is_project() && !looks_pasted(&m.text))
        .collect();
    let Some(first) = said.iter().map(|m| m.seq).min() else {
        return Vec::new();
    };
    store
        .effects_from(slug, first)
        .into_iter()
        .filter(|e| {
            !e.asked
                && matches!(
                    &e.effect,
                    Effect::Start {
                        mode: EscalationMode::Research,
                        ..
                    }
                )
        })
        .filter_map(|e| {
            let message = said.iter().find(|m| m.seq == e.message_seq)?.clone();
            Some((e, message))
        })
        .collect()
}

fn start_of(effect: &MessageEffect) -> Option<&str> {
    match &effect.effect {
        Effect::Start { item_id, .. } => Some(item_id.as_str()),
        _ => None,
    }
}

/// Requests that no longer hold: a start from the chat that was undone
/// (or never applied).
fn withdrawn_requests(store: &DoppelStore, slug: &str, since: u64) -> BTreeSet<Cited> {
    chat_starts(store, slug, since)
        .into_iter()
        .filter(|(e, _)| e.state != EffectState::Applied)
        .map(|(e, _)| Cited::Said(e.message_seq))
        .collect()
}

// ---- 3. Ask ----------------------------------------------------------------

/// doppel is on for the project, not paused, and its CI watch runs.
fn on_here(cfg: &DoppelConfig, ledger: &Ledger) -> bool {
    cfg.enabled
        && !cfg.paused
        && !ledger.paused
        && !ledger.is_muted(WATCH_CI)
        && !cfg.is_muted(WATCH_CI)
}

/// Whether investigations may start on their own where CI failures are
/// (Test), as the settings say now.
fn research_now(cfg: &DoppelConfig) -> Autonomy {
    cfg.research_for(DutyKind::Condition.work_stage())
}

/// Once per beat and project (`duties::after_beat`): take back questions
/// whose evidence no longer holds, post a question asked again, and ask the
/// one question that is due. `project_name`: how the chat names the
/// project. Returns whether the thread or the records changed.
pub(super) fn evaluate(
    svc: &DoppelService,
    slug: &str,
    cfg: &DoppelConfig,
    project_name: &str,
    now: u64,
) -> bool {
    let store = svc.store();
    let ledger = svc.ledger(slug);
    let since = now.saturating_sub(EXAMPLE_WINDOW_MS);
    let withdrawn = withdrawn_requests(store, slug, since);
    let mut examples = store.workflow_examples(slug);
    let mut changed = false;
    for row in store.workflow_responsibilities(slug) {
        let Some(holding) = wf::withdraw_due(&row, &examples, &withdrawn, now) else {
            continue;
        };
        match store.workflow_withdraw(slug, &row.id, &holding, now) {
            Ok(Some(_)) => {
                svc.post(
                    slug,
                    ThreadRole::Event,
                    &format!(
                        "I took back my question about failures of {}: what it rested on no \
                         longer holds.",
                        row.workflow.label()
                    ),
                    None,
                );
                changed = true;
            }
            Ok(None) => {}
            Err(e) => warn!(project = slug, error = %e, "doppel: question not withdrawn"),
        }
    }
    if changed {
        examples = store.workflow_examples(slug);
    }
    let responsibilities = store.workflow_responsibilities(slug);
    for row in responsibilities
        .iter()
        .filter(|r| r.status == Status::Offered && r.message_seq.is_none())
    {
        changed |= post_question(svc, slug, row, now);
    }
    let incidents = store.workflow_incidents(slug);
    let own = own_starts(store, slug, &ledger, &incidents, since, now);
    let due = wf::offer_due(&OfferCheck {
        examples: &examples,
        responsibilities: &responsibilities,
        research: research_now(cfg),
        on: on_here(cfg, &ledger),
        own_starts: &own,
        withdrawn: &withdrawn,
        now_ms: now,
    });
    let Some(offer) = due else {
        return changed;
    };
    let question = wf::offer_question(
        &offer,
        &Wording {
            project: project_name,
            now_ms: now,
            offset_min: local_utc_offset() / 60,
            typical_cost_usd: typical_cost(&ledger),
        },
    );
    match store.workflow_offer(slug, &offer, &question, now) {
        Ok(Some(row)) => {
            info!(project = slug, responsibility = %row.id, "doppel: asked to take over a workflow");
            post_question(svc, slug, &row, now);
            true
        }
        Ok(None) => changed,
        Err(e) => {
            warn!(project = slug, error = %e, "doppel: question not asked");
            changed
        }
    }
}

/// Post `row`'s question and bind the message to it, once.
fn post_question(svc: &DoppelService, slug: &str, row: &Responsibility, now: u64) -> bool {
    let message = ThreadMessage {
        at_ms: now,
        role: ThreadRole::Doppel,
        text: row.question.clone(),
        ..ThreadMessage::default()
    };
    match svc.append(slug, message) {
        Ok(posted) => svc
            .store()
            .workflow_set_message(slug, &row.id, &row.offer_id, posted.seq)
            .unwrap_or_else(|e| {
                warn!(project = slug, error = %e, "doppel: question not bound");
                false
            }),
        Err(e) => {
            warn!(project = slug, error = %e, "doppel: question not posted");
            false
        }
    }
}

/// Investigations doppel started on its own, as `(workflow scope, when)`:
/// its own research episodes on a card of a failure it could tell apart.
fn own_starts(
    store: &DoppelStore,
    slug: &str,
    ledger: &Ledger,
    incidents: &[Incident],
    since: u64,
    now: u64,
) -> Vec<(String, u64)> {
    store
        .episodes_since(slug, since, &[EpisodeKind::Act], EPISODES_READ)
        .into_iter()
        .filter(|e| e.actor == Actor::Doppel && e.verdict.as_deref() == Some("research"))
        .filter_map(|e| {
            let card = e.subject.as_deref()?;
            let item = ledger.items.iter().find(|i| i.id == card)?;
            let key = item.sources.iter().find(|s| wf::is_branch_key(s))?;
            let incident = incidents
                .iter()
                .find(|i| &i.key == key && i.covers(e.at_ms, now))?;
            Some((incident.workflow.scope(), e.at_ms))
        })
        .collect()
}

/// What an investigation cost here lately, on average, when known.
fn typical_cost(ledger: &Ledger) -> Option<f64> {
    let costs: Vec<f64> = ledger
        .runs
        .iter()
        .rev()
        .filter(|r| r.kind == Some(ActivityKind::Researching))
        .filter_map(|r| r.cost_usd.or(r.estimated_cost_usd))
        .filter(|c| *c > 0.0)
        .take(COST_SAMPLE)
        .collect();
    (!costs.is_empty()).then(|| costs.iter().sum::<f64>() / costs.len() as f64)
}

/// The owner's click on responsibility `id`, at the `revision` they saw.
/// Recorded as their click, told in the chat, and returned as it stands.
pub(super) fn answer(
    svc: &DoppelService,
    slug: &str,
    id: &str,
    action: ResponsibilityAction,
    revision: Option<u32>,
    now: u64,
) -> Result<ResponsibilityView, String> {
    let store = svc.store();
    let answered = store
        .workflow_answer(slug, id, action, revision, now)
        .map_err(|e| e.to_string())?;
    let (row, transition) = match answered {
        Answered::Done { row, transition } => (row, transition),
        Answered::Refused(why) => return Err(why.to_string()),
        Answered::Missing => return Err("That question is gone.".to_string()),
    };
    if row.status != Status::Active {
        for run in store
            .workflow_runs(slug)
            .iter()
            .filter(|r| r.responsibility_id == row.id)
        {
            super::delegation::withdraw(
                store,
                slug,
                &format!("auto:{}:{}", row.id, run.incident_id),
            );
        }
    }
    let what = format!(
        "failures of {} on {}",
        row.workflow.label(),
        row.workflow.branch_label()
    );
    clicked(
        svc,
        slug,
        &format!("workflow:{}", row.id),
        &what,
        action.as_str(),
    );
    svc.post(slug, ThreadRole::Event, &receipt(&transition, &what), None);
    if row.status == Status::Offered && row.message_seq.is_none() {
        post_question(svc, slug, &row, now);
    }
    let examples = store.workflow_examples(slug);
    let runs = store.workflow_runs(slug);
    let row = store
        .workflow_responsibilities(slug)
        .into_iter()
        .find(|r| r.id == row.id)
        .unwrap_or(*row);
    Ok(responsibility_view(store, slug, &row, &examples, &runs))
}

/// The chat's line for an answer, by code.
fn receipt(t: &Transition, what: &str) -> String {
    match (t.action.as_str(), t.to) {
        ("adopt", _) => format!(
            "From now on I investigate new {what} on my own and stop at the decision. Failures \
             before this stay yours."
        ),
        ("decline", _) => {
            format!(
                "I won't investigate {what} on my own, and won't ask again unless you reopen it."
            )
        }
        ("stop", _) => format!("I stopped investigating {what} on my own."),
        ("reopen", _) => format!("Asked again about {what}."),
        ("forget", _) => format!("Forgot the pattern of {what} and its examples."),
        (_, Status::Active) => format!("Took back your answer: I investigate new {what} again."),
        _ => format!("Took back your last answer about {what}."),
    }
}

// ---- 4. Act ----------------------------------------------------------------

/// The picker's due work of accepted responsibilities in `slug`: one entry
/// per failure nobody took yet (`pick::rank` appends them to the duties'
/// candidates; their duty id is the failure's condition).
pub(super) fn candidates(
    store: &DoppelStore,
    slug: &str,
    now: u64,
    offset_min: i32,
) -> Vec<Candidate> {
    wf::candidates(
        &store.workflow_responsibilities(slug),
        &store.workflow_incidents(slug),
        &store.workflow_runs(slug),
        now,
        offset_min,
    )
}

/// Whether the picker's `duty_id` is a failure an accepted responsibility
/// covers: then [`check`] and [`start`] handle it, not the duty step.
pub(super) fn owns(store: &DoppelStore, slug: &str, duty_id: &str) -> bool {
    let responsibilities = store.workflow_responsibilities(slug);
    let incidents = store.workflow_incidents(slug);
    wf::owner_of(&responsibilities, &incidents, duty_id).is_some()
}

/// The cards whose investigation a responsibility ran: no fix starts from
/// that result on its own (`dispatch_fix` refuses `FixOrigin::Auto` for
/// them).
pub(super) fn holds_fix(store: &DoppelStore, slug: &str, item_id: &str) -> bool {
    store.workflow_runs(slug).iter().any(|r| {
        r.item_id.as_deref() == Some(item_id)
            && matches!(r.state, RunState::Started | RunState::Finished)
    })
}

/// The cards the broader permission question does not count again
/// (`trust::permission_offers_reserving`).
pub(super) fn reserved_items(store: &DoppelStore, slug: &str) -> BTreeSet<String> {
    wf::reserved_items(&store.workflow_examples(slug))
}

/// What [`dispatch`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Prepared {
    /// Reserved, with its card: start the investigation of `item_id`.
    Launch {
        item_id: String,
        responsibility_id: String,
        incident_id: String,
    },
    /// An investigation is due (a check: nothing reserved).
    Due,
    /// Settled without an investigation, in this state.
    Settled(RunState),
    /// Not now; why.
    Wait(&'static str),
    /// Nothing to do.
    Nothing,
}

/// What [`dispatch`] reads about the project now.
#[derive(Debug, Clone, Copy)]
pub(super) struct Gate<'a> {
    pub cfg: &'a DoppelConfig,
    pub ledger: &'a Ledger,
    /// The budget, the pace and the daily cap of strong runs allow a paid
    /// start.
    pub budget_ok: bool,
    pub now: u64,
}

/// Decide about the failure behind the picker's `duty_id` from what holds
/// now (`workflow::decide`), and act on it: settle what needs no
/// investigation (a handoff marks its card's Investigate), and, with
/// `reserve`, reserve the one investigation with its card.
pub(super) fn dispatch(
    svc: &DoppelService,
    slug: &str,
    duty_id: &str,
    gate: &Gate<'_>,
    reserve: bool,
) -> Prepared {
    let Gate {
        cfg,
        ledger,
        budget_ok,
        now,
    } = *gate;
    let store = svc.store();
    let responsibilities = store.workflow_responsibilities(slug);
    let incidents = store.workflow_incidents(slug);
    let Some((row, incident)) = wf::owner_of(&responsibilities, &incidents, duty_id) else {
        return Prepared::Nothing;
    };
    let runs = store.workflow_runs(slug);
    let run = runs
        .iter()
        .find(|r| r.responsibility_id == row.id && r.incident_id == incident.id);
    let card = live_card(ledger, &incident.key);
    let investigated = card.is_some_and(|c| {
        svc.researching(slug).contains(&c.id)
            || store
                .duties(slug, DutyFilter::TouchedSince(incident.opened_at_ms))
                .iter()
                .any(|d| {
                    d.kind == DutyKind::Decision
                        && d.item_id.as_deref() == Some(c.id.as_str())
                        && d.created_at_ms >= incident.opened_at_ms
                })
    });
    let fix_live = card.is_some_and(|c| {
        let prefix = format!("fix:{}@", c.id);
        store.duties(slug, DutyFilter::Live).iter().any(|d| {
            d.kind == DutyKind::Fix
                && (d.item_id.as_deref() == Some(c.id.as_str()) || d.subject.starts_with(&prefix))
        })
    });
    let decided = wf::decide(&DispatchFacts {
        responsibility: row,
        incident,
        run,
        research: research_now(cfg),
        on: on_here(cfg, ledger),
        card,
        investigated,
        fix_live,
        turned_down: card.is_none() && ledger.source_known(&incident.key),
        budget_ok,
    });
    debug!(
        project = slug,
        duty = duty_id,
        ?decided,
        "doppel: accepted workflow failure"
    );
    match decided {
        Dispatch::Nothing => Prepared::Nothing,
        Dispatch::Wait(why) => Prepared::Wait(why),
        Dispatch::Investigate if !reserve => Prepared::Due,
        Dispatch::Investigate => reserve_investigation(svc, slug, row, incident, now),
        Dispatch::Handoff => {
            settle_without(svc, slug, row, incident, RunState::HandedOff, None, now)
        }
        Dispatch::Withhold => {
            settle_without(svc, slug, row, incident, RunState::Withheld, Some(OFF), now)
        }
        Dispatch::Follow(why) => {
            settle_without(svc, slug, row, incident, RunState::Followed, Some(why), now)
        }
        Dispatch::Leave => {
            settle_without(svc, slug, row, incident, RunState::Left, Some(LEFT), now)
        }
    }
}

/// The live card about fact `key`, if any.
fn live_card<'a>(ledger: &'a Ledger, key: &str) -> Option<&'a DoppelItem> {
    ledger
        .items
        .iter()
        .find(|i| i.status.is_live() && i.sources.iter().any(|s| s == key))
}

/// Take the failure for an investigation: its card (reused, or written by
/// code from the incident), then the run, reserved while the
/// responsibility is still what was decided on.
fn reserve_investigation(
    svc: &DoppelService,
    slug: &str,
    row: &Responsibility,
    incident: &Incident,
    now: u64,
) -> Prepared {
    let mut card = None;
    svc.mutate(slug, |ledger, at| {
        match wf::ensure_card(ledger, incident, at) {
            Some((id, added)) => {
                card = Some(id);
                added
            }
            None => false,
        }
    });
    let Some(item_id) = card else {
        return settle_without(svc, slug, row, incident, RunState::Left, Some(LEFT), now);
    };
    let mut run = WorkflowRun::new(row, incident, RunState::Reserved, now);
    run.item_id = Some(item_id.clone());
    match svc.store().workflow_reserve_run(slug, &run) {
        Ok(true) => Prepared::Launch {
            item_id,
            responsibility_id: row.id.clone(),
            incident_id: incident.id.clone(),
        },
        Ok(false) => Prepared::Nothing,
        Err(e) => {
            warn!(project = slug, error = %e, "doppel: workflow run not reserved");
            Prepared::Nothing
        }
    }
}

/// Settle the failure without an investigation. A handoff leaves one
/// Investigate on its card, spending nothing.
fn settle_without(
    svc: &DoppelService,
    slug: &str,
    row: &Responsibility,
    incident: &Incident,
    state: RunState,
    note: Option<&str>,
    now: u64,
) -> Prepared {
    let mut run = WorkflowRun::new(row, incident, state, now);
    run.note = note.map(str::to_string);
    if state == RunState::HandedOff {
        let mut card = None;
        svc.mutate(slug, |ledger, at| {
            let Some((id, added)) = wf::ensure_card(ledger, incident, at) else {
                return false;
            };
            let marked = ledger.item_mut(&id).is_some_and(mark_investigate);
            card = Some(id);
            added || marked
        });
        run.item_id = card;
    }
    match svc.store().workflow_reserve_run(slug, &run) {
        Ok(true) => Prepared::Settled(state),
        Ok(false) => Prepared::Nothing,
        Err(e) => {
            warn!(project = slug, error = %e, "doppel: workflow run not recorded");
            Prepared::Nothing
        }
    }
}

/// Whether the picker's `duty_id` may start now (`pick::pick_in`'s step
/// gate, for the entries [`owns`] says are a responsibility's): an
/// investigation that is due is `Go`; one settled without an investigation
/// was written; one that waits is skipped.
pub(super) fn check(
    svc: &DoppelService,
    slug: &str,
    cfg: &DoppelConfig,
    ledger: &Ledger,
    duty_id: &str,
    project: &ProjectBudget,
    now: u64,
) -> StepCheck {
    if project.session_working || project.look_running {
        return StepCheck::Skip;
    }
    let gate = Gate {
        cfg,
        ledger,
        budget_ok: !project.budget.spent
            && project.budget.pace.routine()
            && strong_runs_left(svc, slug, cfg, ledger),
        now,
    };
    match dispatch(svc, slug, duty_id, &gate, false) {
        Prepared::Due | Prepared::Launch { .. } => StepCheck::Go,
        Prepared::Settled(_) => StepCheck::Written,
        Prepared::Wait(_) | Prepared::Nothing => StepCheck::Skip,
    }
}

/// The project's daily cap of strong runs is not reached.
fn strong_runs_left(svc: &DoppelService, slug: &str, cfg: &DoppelConfig, ledger: &Ledger) -> bool {
    runs_today(ledger, true) + svc.research_in_flight(slug) < cfg.daily_strong_cap as usize
}

/// Start what the picker chose for `duty_id` (`pick::start`, for the
/// entries [`owns`] says are a responsibility's): decided again from what
/// holds now, reserved, marked started right before the investigation
/// runs, and settled when it could not start.
pub(super) fn start<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: String,
    duty_id: String,
) {
    let (s, handle) = (svc.clone(), app.clone());
    tauri::async_runtime::spawn(async move {
        let (s2, h2, slug2) = (s.clone(), handle.clone(), slug.clone());
        let prepared = tauri::async_runtime::spawn_blocking(move || {
            let state: tauri::State<'_, AppHandleState> = h2.state();
            let Some(cfg) = state
                .config_store
                .lock()
                .ok()
                .map(|store| super::config_for_project(&store, &slug2))
            else {
                return Prepared::Nothing;
            };
            let ledger = s2.ledger(&slug2);
            let gate = Gate {
                cfg: &cfg,
                ledger: &ledger,
                budget_ok: !s2.budget_spent(&state, &cfg)
                    && s2.pace(&state, &cfg, cfg.harness).routine()
                    && strong_runs_left(&s2, &slug2, &cfg, &ledger),
                now: now_ms(),
            };
            dispatch(&s2, &slug2, &duty_id, &gate, true)
        })
        .await
        .unwrap_or(Prepared::Nothing);
        let (item_id, responsibility_id, incident_id) = match prepared {
            Prepared::Launch {
                item_id,
                responsibility_id,
                incident_id,
            } => (item_id, responsibility_id, incident_id),
            Prepared::Settled(_) => {
                super::notify(&handle, &slug);
                return;
            }
            Prepared::Due | Prepared::Wait(_) | Prepared::Nothing => return,
        };
        info!(project = %slug, item = %item_id, "doppel: investigating a failure as accepted");
        super::notify(&handle, &slug);
        if let Err(skip) = s
            .research_from(
                &handle,
                &slug,
                Research::Item(item_id.clone()),
                false,
                Some(raum_core::doppel::store::delegation::SourceRef {
                    stages: vec![raum_core::config::WorkStage::Test],
                    ..super::delegation::own_source(
                        raum_core::doppel::store::delegation::SourceKind::Responsibility,
                        &format!("{responsibility_id}:{incident_id}"),
                        false,
                    )
                }),
            )
            .await
        {
            let note = format!("it could not start ({skip:?}); it is yours to start");
            settle_run(
                &s,
                &slug,
                &responsibility_id,
                &incident_id,
                Err(&note),
                now_ms(),
            );
            super::notify(&handle, &slug);
        }
    });
}

/// After shared attempts have been reconciled, adopt only a verified
/// investigation's decision. A quit even before the claim leaves one
/// Investigate click, never another automatic start for this incident.
pub(super) fn recover_runs(svc: &DoppelService, slug: &str, now: u64) {
    use raum_core::doppel::store::delegation::AttemptState;

    let store = svc.store();
    for run in store.workflow_runs(slug) {
        if run.updated_at_ms >= now || !matches!(run.state, RunState::Reserved | RunState::Started)
        {
            continue;
        }
        let decision = run
            .attempt_id
            .and_then(|id| store.attempt(slug, id))
            .filter(|a| a.state == AttemptState::Verified)
            .and_then(|_| newest_decision(store, slug, run.item_id.as_deref()?, run.updated_at_ms));
        settle_run(
            svc,
            slug,
            &run.responsibility_id,
            &run.incident_id,
            decision.as_ref().ok_or(FAILED),
            now,
        );
    }
}

/// One Investigate click on card `item_id`, for the owner.
fn recommend(svc: &DoppelService, slug: &str, item_id: Option<&str>) {
    let Some(id) = item_id else {
        return;
    };
    svc.mutate(slug, |ledger, _| {
        ledger.item_mut(id).is_some_and(mark_investigate)
    });
}

/// Mark Investigate on a live card that recommends nothing yet (a fix a
/// decision recommended stays the better click). Returns whether it
/// changed.
fn mark_investigate(item: &mut DoppelItem) -> bool {
    if !item.status.is_live() || item.recommended.is_some() {
        return false;
    }
    item.recommended = Some(EscalationMode::Research);
    true
}

/// Settle the run of an investigation that ended: the decision is noted
/// on the failure's condition, which stays open until CI passes.
fn settle_run(
    svc: &DoppelService,
    slug: &str,
    responsibility_id: &str,
    incident_id: &str,
    result: Result<&Duty, &str>,
    now: u64,
) -> bool {
    let store = svc.store();
    let mut took = false;
    let written = store.workflow_update_run(slug, responsibility_id, incident_id, now, |r| {
        if !matches!(r.state, RunState::Reserved | RunState::Started) {
            return false;
        }
        match result {
            Ok(d) => {
                r.state = RunState::Finished;
                r.decision_id = Some(d.id.clone());
            }
            Err(note) => {
                r.state = RunState::Skipped;
                r.note = Some(note.to_string());
            }
        }
        took = true;
        true
    });
    let run = match written {
        Ok(Some(run)) if took => run,
        Ok(_) => return false,
        Err(e) => {
            warn!(project = slug, error = %e, "doppel: workflow run not settled");
            return false;
        }
    };
    let Ok(decision) = result else {
        recommend(svc, slug, run.item_id.as_deref());
        return true;
    };
    let incident = store
        .workflow_incidents(slug)
        .into_iter()
        .find(|i| i.id == run.incident_id);
    if let Some(incident) = incident {
        let evidence = wf::investigated_evidence(&incident, wf::verdict_of(decision), now);
        if let Err(e) = store.update_duty(slug, &incident.id, now, |d| {
            if !d.state.is_live() {
                return false;
            }
            d.evidence.push(evidence.clone());
            true
        }) {
            warn!(project = slug, error = %e, "doppel: the failure's finding not noted");
        }
    }
    true
}

// ---- 5. Reply detail -------------------------------------------------------

/// What applies to doppel's replies in a project, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyView {
    /// In force here now, and where it comes from.
    pub detail: Option<ReplyDetail>,
    pub source: Option<ReplySource>,
    /// The owner's own choice for this project.
    pub project: Option<ReplyDetail>,
    /// What this project's remarks settle, and the remarks (inspectable).
    pub learned: Option<ReplyDetail>,
    pub learned_kind: Option<LocalKind>,
    pub evidence: Vec<CitedView>,
    /// The owner's choice for every project: the choice alone.
    pub shared: Option<ReplyDetail>,
    /// This project's habit could be offered for every project.
    pub suggest_share: Option<ReplyDetail>,
}

/// An owner's change of reply detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum ReplyChange {
    /// Their choice for this project; `None` clears it.
    Project { detail: Option<ReplyDetail> },
    /// Forget what this project's remarks taught so far.
    Forget,
    /// Use `detail` in every project: only the choice travels.
    Share { detail: ReplyDetail },
    /// Remove the choice for every project; no copy stays anywhere.
    Unshare,
}

/// doppel may learn from the owner's own sessions in this project.
fn sessions_on(cfg: &DoppelConfig, ledger: &Ledger) -> bool {
    !(ledger.is_muted(WATCH_SESSIONS) || cfg.is_muted(WATCH_SESSIONS))
}

#[derive(Debug)]
struct Reply {
    choice: ReplyChoice,
    local: Option<LocalReply>,
    shared: Option<ReplyDetail>,
}

fn reply_of(store: &DoppelStore, slug: &str, sessions: bool, now: u64) -> Reply {
    let choice = store.workflow_state(slug).reply;
    let shared = store.reply_shared();
    let requests = reply_requests_in(store, slug, sessions, now);
    let local = local_reply(&requests, choice.forgotten_before_ms, shared);
    Reply {
        choice,
        local,
        shared,
    }
}

/// The line a prompt carries for the reply detail in force in `slug`, if
/// any: fixed text, the same in every project (`ReplyDetail::directive`).
/// For the chat's reply and the investigation's report (`build_research_prompt`).
pub(super) fn reply_directive(
    store: &DoppelStore,
    slug: &str,
    cfg: &DoppelConfig,
    ledger: &Ledger,
    now: u64,
) -> Option<&'static str> {
    let reply = reply_of(store, slug, sessions_on(cfg, ledger), now);
    effective_reply(&reply.choice, reply.local.as_ref(), reply.shared).map(|(d, _)| d.directive())
}

/// What the settings show about reply detail in `slug`.
pub(super) fn reply_view(
    store: &DoppelStore,
    slug: &str,
    cfg: &DoppelConfig,
    ledger: &Ledger,
    now: u64,
) -> ReplyView {
    let reply = reply_of(store, slug, sessions_on(cfg, ledger), now);
    let effective = effective_reply(&reply.choice, reply.local.as_ref(), reply.shared);
    ReplyView {
        detail: effective.map(|(d, _)| d),
        source: effective.map(|(_, s)| s),
        project: reply.choice.project,
        learned: reply.local.as_ref().map(|l| l.detail),
        learned_kind: reply.local.as_ref().map(|l| l.kind),
        evidence: reply
            .local
            .as_ref()
            .map(|l| cited_views(store, slug, &l.evidence))
            .unwrap_or_default(),
        shared: reply.shared,
        suggest_share: share_suggestion(reply.local.as_ref(), reply.shared),
    }
}

/// Apply the owner's `change`, recorded as their click.
pub(super) fn change_reply(
    svc: &DoppelService,
    slug: &str,
    cfg: &DoppelConfig,
    change: ReplyChange,
    now: u64,
) -> Result<ReplyView, String> {
    let store = svc.store();
    let (verdict, label) = match change {
        ReplyChange::Project { detail } => {
            store
                .update_workflow_state(slug, |s| {
                    let before = s.reply.project;
                    s.reply.project = detail;
                    before != detail
                })
                .map_err(|e| e.to_string())?;
            (
                "reply_project",
                detail.map_or("as learned", ReplyDetail::label),
            )
        }
        ReplyChange::Forget => {
            store
                .update_workflow_state(slug, |s| {
                    s.reply.forgotten_before_ms = now;
                    true
                })
                .map_err(|e| e.to_string())?;
            ("reply_forget", "what replies should be like")
        }
        ReplyChange::Share { detail } => {
            store
                .set_reply_shared(Some(detail), now)
                .map_err(|e| e.to_string())?;
            ("reply_share", detail.label())
        }
        ReplyChange::Unshare => {
            store
                .set_reply_shared(None, now)
                .map_err(|e| e.to_string())?;
            ("reply_unshare", "replies in every project")
        }
    };
    clicked(svc, slug, "reply_detail", label, verdict);
    let ledger = svc.ledger(slug);
    Ok(reply_view(store, slug, cfg, &ledger, now))
}

// ---- views and commands ----------------------------------------------------

/// One example as the owner inspects it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExampleView {
    pub incident_id: String,
    pub failed_at_ms: u64,
    pub run_id: u64,
    pub url: String,
    pub commit: String,
    pub verdict: String,
    pub disposition: &'static str,
    pub request: Option<CitedView>,
    pub item_id: String,
}

/// One failure a responsibility handled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunView {
    pub incident_id: String,
    pub state: &'static str,
    pub item_id: Option<String>,
    pub decision_id: Option<String>,
    pub note: Option<String>,
    pub at_ms: u64,
}

/// One responsibility with its question, its examples, its receipts and
/// what it did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponsibilityView {
    pub id: String,
    pub workflow: String,
    pub branch: String,
    pub repo: String,
    pub status: &'static str,
    pub revision: u32,
    pub question: String,
    /// The thread message that asks it: its buttons go there.
    pub message_seq: Option<u64>,
    pub actions: Vec<&'static str>,
    pub active_since_ms: Option<u64>,
    pub examples: Vec<ExampleView>,
    pub history: Vec<Transition>,
    pub runs: Vec<RunView>,
}

/// Everything learned about workflows and replies in a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowView {
    pub responsibilities: Vec<ResponsibilityView>,
    pub reply: ReplyView,
}

fn responsibility_view(
    store: &DoppelStore,
    slug: &str,
    row: &Responsibility,
    examples: &[Example],
    runs: &[WorkflowRun],
) -> ResponsibilityView {
    let shown: Vec<&Example> = row
        .examples
        .iter()
        .filter_map(|id| examples.iter().find(|e| &e.incident_id == id))
        .collect();
    let requests: Vec<Cited> = shown.iter().filter_map(|e| e.request).collect();
    let cited = cited_views(store, slug, &requests);
    ResponsibilityView {
        id: row.id.clone(),
        workflow: row.workflow.workflow.clone(),
        branch: row.workflow.branch.clone(),
        repo: row.workflow.repo.clone(),
        status: row.status.as_str(),
        revision: row.revision,
        question: row.question.clone(),
        message_seq: row.message_seq,
        actions: row.actions(),
        active_since_ms: row.active_since_ms,
        examples: shown
            .iter()
            .map(|e| ExampleView {
                incident_id: e.incident_id.clone(),
                failed_at_ms: e.failed_at_ms,
                run_id: e.run.run_id,
                url: e.run.url.clone(),
                commit: e.run.short_sha().to_string(),
                verdict: e.verdict.clone(),
                disposition: e.disposition.as_str(),
                request: e.request.and_then(|r| {
                    let id = r.to_string();
                    cited.iter().find(|c| c.id == id).cloned()
                }),
                item_id: e.item_id.clone(),
            })
            .collect(),
        history: row.history.clone(),
        runs: runs
            .iter()
            .filter(|r| r.responsibility_id == row.id)
            .map(|r| RunView {
                incident_id: r.incident_id.clone(),
                state: r.state.as_str(),
                item_id: r.item_id.clone(),
                decision_id: r.decision_id.clone(),
                note: r.note.clone(),
                at_ms: r.updated_at_ms,
            })
            .collect(),
    }
}

/// What the owner can inspect and change in `slug`.
pub(super) fn view(
    store: &DoppelStore,
    slug: &str,
    cfg: &DoppelConfig,
    ledger: &Ledger,
    now: u64,
) -> WorkflowView {
    let examples = store.workflow_examples(slug);
    let runs = store.workflow_runs(slug);
    WorkflowView {
        responsibilities: store
            .workflow_responsibilities(slug)
            .iter()
            .filter(|r| r.status != Status::Withdrawn)
            .map(|r| responsibility_view(store, slug, r, &examples, &runs))
            .collect(),
        reply: reply_view(store, slug, cfg, ledger, now),
    }
}

fn config_of(state: &AppHandleState, slug: &str) -> DoppelConfig {
    state
        .config_store
        .lock()
        .ok()
        .map(|store| super::config_for_project(&store, slug))
        .unwrap_or_default()
}

#[tauri::command(async)]
pub fn doppel_workflow_view(
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    project_slug: String,
) -> WorkflowView {
    let cfg = config_of(&state, &project_slug);
    let ledger = svc.ledger(&project_slug);
    view(svc.store(), &project_slug, &cfg, &ledger, now_ms())
}

/// The owner's answer to a responsibility, from its message's buttons or
/// its ⋯ menu: `adopt`, `decline`, `stop`, `reopen`, `undo` or `forget`, at
/// the `revision` they saw.
#[tauri::command(async)]
pub fn doppel_workflow_answer<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    id: String,
    action: ResponsibilityAction,
    revision: Option<u32>,
) -> Result<ResponsibilityView, String> {
    let answered = answer(&svc, &project_slug, &id, action, revision, now_ms());
    if answered.is_ok() {
        super::notify(&app, &project_slug);
    }
    answered
}

/// The owner's change of reply detail.
#[tauri::command(async)]
pub fn doppel_reply_detail<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    change: ReplyChange,
) -> Result<ReplyView, String> {
    let cfg = config_of(&state, &project_slug);
    let changed = change_reply(&svc, &project_slug, &cfg, change, now_ms());
    if changed.is_ok() {
        super::notify(&app, &project_slug);
    }
    changed
}

/// The owner's verified requests on a card, for the tests.
#[cfg(test)]
fn requests_in(store: &DoppelStore, slug: &str, item_id: &str, now: u64) -> Vec<OwnerRequest> {
    owner_requests(store, slug, item_id, now.saturating_sub(EXAMPLE_WINDOW_MS))
}
