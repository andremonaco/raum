//! One project's picture (gap 12): what doppel owes there, who acts next,
//! by when and since when, and what was settled this week. Read by the
//! project's own settings under doppel; the chat's ⋯ entries **Already
//! done** and **Not needed** settle a duty through [`doppel_duty_settle`].

use std::collections::BTreeMap;

use raum_core::doppel::duty::{ACTION_DONE, ACTION_DROP, covering};
use raum_core::doppel::duty::{Evidence, EvidenceSource};
use raum_core::doppel::{
    Actor, DoppelStore, Duty, DutyFilter, DutyState, DutyView, Ledger, Origin,
};
use serde::Serialize;
use tauri::{AppHandle, Runtime, State};
use tracing::warn;

use super::service::{DoppelService, now_ms};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// Settled duties shown in the picture: those of the last week, at most
/// this many.
const SETTLED_SHOWN_MS: u64 = 7 * DAY_MS;
const SETTLED_SHOWN: usize = 20;

/// What one project owes and what was settled lately.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPicture {
    pub project_slug: String,
    /// Live: the developer's first, then by date, then the oldest.
    pub owed: Vec<DutyView>,
    /// Settled in the last seven days, newest first, at most twenty.
    pub settled: Vec<DutyView>,
    /// When each watch last answered, and the ones that cannot be read now.
    pub checked_at_ms: BTreeMap<String, u64>,
    pub blind: BTreeMap<String, String>,
}

/// When what settles a duty was last looked at: for a standing failure,
/// the last answer that covered it (a watch that only ran, capped, does
/// not count); for any other duty, its last step.
fn checked_at(duty: &Duty) -> u64 {
    if duty.kind.standing() {
        duty.observed_at_ms
    } else {
        duty.updated_at_ms.max(duty.observed_at_ms)
    }
}

/// `duties` as the frontend reads them, each live standing one with the
/// live duty that covers it, if any.
pub(super) fn duty_views(duties: &[Duty]) -> Vec<DutyView> {
    let covers = covering(duties);
    duties
        .iter()
        .map(|d| d.view(checked_at(d), covers.get(&d.id).cloned()))
        .collect()
}

/// The picture from a ledger and the project's duties (live and lately
/// settled; anything else in `duties` is left out).
fn picture(slug: &str, ledger: &Ledger, duties: &[Duty], now: u64) -> ProjectPicture {
    let mut owed: Vec<&Duty> = duties.iter().filter(|d| d.state.is_live()).collect();
    owed.sort_by(|a, b| {
        (a.next_actor != Actor::Developer)
            .cmp(&(b.next_actor != Actor::Developer))
            .then(
                a.due_ms
                    .unwrap_or(u64::MAX)
                    .cmp(&b.due_ms.unwrap_or(u64::MAX)),
            )
            .then(a.created_at_ms.cmp(&b.created_at_ms))
            .then(a.id.cmp(&b.id))
    });
    let week_ago = now.saturating_sub(SETTLED_SHOWN_MS);
    let mut settled: Vec<&Duty> = duties
        .iter()
        .filter(|d| !d.state.is_live() && d.closed_at_ms.is_some_and(|c| c >= week_ago))
        .collect();
    settled.sort_by(|a, b| {
        b.closed_at_ms
            .cmp(&a.closed_at_ms)
            .then(b.updated_at_ms.cmp(&a.updated_at_ms))
            .then(a.id.cmp(&b.id))
    });
    settled.truncate(SETTLED_SHOWN);
    // Covers are worked out over the live duties, whichever list a view
    // ends up in.
    let views = duty_views(duties);
    let view_of = |d: &Duty| {
        views
            .iter()
            .find(|v| v.id == d.id)
            .cloned()
            .unwrap_or_else(|| d.view(checked_at(d), None))
    };
    ProjectPicture {
        project_slug: slug.to_string(),
        owed: owed.into_iter().map(view_of).collect(),
        settled: settled.into_iter().map(view_of).collect(),
        checked_at_ms: ledger.checked_at_ms.clone(),
        blind: ledger.blind.clone(),
    }
}

/// What one project owes, who acts next, by when, and what was settled in
/// the last week.
#[tauri::command(async)]
pub fn doppel_project_picture(
    svc: State<'_, DoppelService>,
    project_slug: String,
) -> ProjectPicture {
    let now = now_ms();
    let ledger = svc.ledger(&project_slug);
    let store = svc.store();
    let mut duties = store.duties(&project_slug, DutyFilter::Live);
    duties.extend(store.duties(
        &project_slug,
        DutyFilter::ClosedSince(now.saturating_sub(SETTLED_SHOWN_MS)),
    ));
    picture(&project_slug, &ledger, &duties, now)
}

/// The developer settles a duty from a message's ⋯ menu: `done` (Already
/// done) or `drop` (Not needed). Only what the live duty offers
/// ([`Duty::actions`]) is taken; anything else is refused with its reason
/// ([`Duty::settle_refusal`]).
#[tauri::command(async)]
pub fn doppel_duty_settle<R: Runtime>(
    app: AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    duty_id: String,
    how: String,
) -> Result<(), String> {
    settle(svc.store(), &project_slug, &duty_id, &how, now_ms())?;
    super::notify(&app, &project_slug);
    Ok(())
}

/// Why `how` is not taken on `duty`: it is not among what the duty offers
/// (and settling covers only `done` and `drop`; other kinds' own actions go
/// through their own commands).
fn refusal(duty: &Duty, how: &str) -> Option<&'static str> {
    let offered = duty.actions().contains(&how);
    (!offered || !matches!(how, ACTION_DONE | ACTION_DROP)).then(|| duty.settle_refusal())
}

/// [`doppel_duty_settle`] without the app: settle and return the duty as
/// written. The change is the developer's click: evidence from the
/// developer, and the duty's origin becomes `developer_click`.
fn settle(
    store: &DoppelStore,
    slug: &str,
    duty_id: &str,
    how: &str,
    now: u64,
) -> Result<Duty, String> {
    const GONE: &str = "doppel no longer has that.";
    // Read first: a kind this build does not know is never rewritten, but
    // the developer is still told why nothing happened.
    let duty = store
        .duties(slug, DutyFilter::All)
        .into_iter()
        .find(|d| d.id == duty_id)
        .ok_or_else(|| GONE.to_string())?;
    if let Some(why) = refusal(&duty, how) {
        return Err(why.to_string());
    }
    let mut refused: Option<&'static str> = None;
    let written = store.update_duty(slug, duty_id, now, |d| {
        // It may have moved since it was read.
        if let Some(why) = refusal(d, how) {
            refused = Some(why);
            return false;
        }
        let (state, result) = if how == ACTION_DONE {
            (DutyState::Done, "You marked it done.")
        } else {
            (DutyState::Dropped, "You said it is not needed.")
        };
        d.state = state;
        d.result = Some(result.to_string());
        d.origin = Origin::DeveloperClick;
        d.retry_at_ms = None;
        d.evidence.push(Evidence {
            source: EvidenceSource::Developer,
            at_ms: now,
            text: result.to_string(),
            ..Evidence::default()
        });
        true
    });
    match written {
        Err(e) => {
            warn!(error = %e, project = slug, "doppel: duty not settled");
            Err("doppel could not save that just now.".to_string())
        }
        Ok(_) if refused.is_some() => Err(refused.unwrap_or_default().to_string()),
        Ok(Some(duty)) => Ok(duty),
        // Gone, or unreadable, since it was read.
        Ok(None) => Err(GONE.to_string()),
    }
}

#[cfg(test)]
mod tests;
