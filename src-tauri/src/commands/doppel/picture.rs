//! The project picture: what doppel holds about one project, read by that
//! project's settings under doppel (`doppel_project_picture`).
//!
//! Plan 30 puts where the project stands here ([`SituationView`]); plan 40's
//! P4.6 adds what doppel owes (`owed`, `settled`, `checked_at_ms`, `blind`)
//! and `doppel_duty_settle` to the same struct and file. There is no second
//! read command.

use std::collections::BTreeMap;

use raum_core::config::DoppelConfig;
use raum_core::doppel::Ledger;
use raum_core::doppel::situation::{Commitment, Focus, OutsideAuthors, Selection, WorkState};
use serde::Serialize;
use tauri::State;

use super::service::{self, DoppelService};
use super::{pick, watch};
use crate::state::AppHandleState;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPicture {
    pub project_slug: String,
    pub situation: SituationView,
}

/// Where a project stands, as its settings show it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SituationView {
    pub commitments: Vec<Commitment>,
    /// The focus while it lasts (an expired guess is not shown).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus: Option<Focus>,
    pub state: WorkState,
    /// People outside the project who opened issues or pull requests; absent
    /// when none were seen or the count was never read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside: Option<OutsideAuthors>,
    /// What the last inventory pass could not read, and why.
    pub blind: BTreeMap<String, String>,
    /// What doppel would pick here on its own now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<Selection>,
    /// What it last picked here on its own, and when.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<LastSelection>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastSelection {
    #[serde(flatten)]
    pub selection: Selection,
    pub at_ms: u64,
}

/// Build the view from the ledger: `next` is what the picker ranks first for
/// this project (`pick::rank`, the project's mutes applied), `last` the
/// newest run that had a selection.
pub(super) fn situation_view(
    ledger: &Ledger,
    cfg: &DoppelConfig,
    live_duties: &[String],
    now_ms: u64,
    offset_min: i32,
) -> SituationView {
    let situation = &ledger.situation;
    SituationView {
        commitments: situation.commitments.clone(),
        focus: situation.live_focus(now_ms).cloned(),
        state: ledger.work_state(now_ms),
        outside: situation.inventory.outside.filter(|o| o.people > 0),
        blind: situation.inventory.blind.clone(),
        next: pick::rank(ledger, cfg, live_duties, now_ms, offset_min)
            .into_iter()
            .next(),
        last: ledger.runs.iter().rev().find_map(|run| {
            run.selection.clone().map(|selection| LastSelection {
                selection,
                at_ms: run.at_ms,
            })
        }),
    }
}

/// The picture of one project.
#[tauri::command(async)]
pub fn doppel_project_picture(
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    project_slug: String,
) -> ProjectPicture {
    let cfg = state
        .config_store
        .lock()
        .ok()
        .map(|store| super::config_for_project(&store, &project_slug))
        .unwrap_or_default();
    let situation = situation_view(
        &svc.ledger(&project_slug),
        &cfg,
        &svc.live_duty_subjects(&project_slug),
        service::now_ms(),
        watch::local_utc_offset() / 60,
    );
    ProjectPicture {
        project_slug,
        situation,
    }
}

#[cfg(test)]
mod tests {
    use raum_core::doppel::model::FactState;
    use raum_core::doppel::situation::{Action, FocusSource, ObservedRelease, Rung};
    use raum_core::doppel::{RunRecord, WorkKind};

    use super::*;

    const NOW: u64 = 1_796_385_600_000; // 4 Dec 2026, 12:00 UTC
    const DAY_MS: u64 = 24 * 60 * 60 * 1000;

    fn ledger() -> Ledger {
        let mut ledger = Ledger::default();
        ledger.situation.observe_releases(
            &[ObservedRelease {
                tag: "v2.1.0".into(),
                published_ms: NOW - 6 * DAY_MS,
                draft: false,
                prerelease: false,
            }],
            NOW,
        );
        ledger.situation.focus = Some(Focus {
            id: "abc123".into(),
            text: "Get the importer working".into(),
            kind: WorkKind::Evolve,
            set_by: FocusSource::Drafted,
            at_ms: NOW - DAY_MS,
            expires_ms: NOW + 6 * DAY_MS,
            ..Focus::default()
        });
        ledger.facts.insert(
            "pull_requests:review:41".into(),
            FactState {
                digest: "d41".into(),
                first_seen_ms: NOW - DAY_MS,
                since_ms: NOW - 2 * DAY_MS,
                summary: "Review requested: #41".into(),
            },
        );
        ledger
    }

    #[test]
    fn picture_has_situation_and_next() {
        let mut ledger = ledger();
        let earlier = Selection {
            rung: Rung::Focus,
            kind: WorkKind::Evolve,
            action: Action::Look,
            subject: "focus:abc123".into(),
            reason: "you are working toward “Get the importer working”".into(),
            because: "the developer is working toward “Get the importer working”".into(),
            evidence_at_ms: NOW - DAY_MS,
            guess: true,
        };
        ledger.runs.push(RunRecord {
            at_ms: NOW - 3 * DAY_MS,
            selection: Some(earlier.clone()),
            elective: true,
            ..RunRecord::default()
        });
        ledger.runs.push(RunRecord {
            at_ms: NOW - DAY_MS,
            ..RunRecord::default()
        });
        let cfg = DoppelConfig::default();
        let view = situation_view(&ledger, &cfg, &[], NOW, 0);

        assert_eq!(view.commitments.len(), 1);
        assert_eq!(view.commitments[0].subject, "v2.1.0");
        assert_eq!(view.focus.as_ref().map(|f| f.id.as_str()), Some("abc123"));
        assert_eq!(view.state, WorkState::Unknown, "nothing read is not idle");
        assert_eq!(view.outside, None);
        // Someone waiting outranks the focus.
        let next = view.next.clone().unwrap();
        assert_eq!(next.rung, Rung::Demand);
        assert_eq!(next.subject, "pull_requests:review:41#d41");
        // The newest run that had a selection, not the newest run.
        assert_eq!(
            view.last,
            Some(LastSelection {
                selection: earlier,
                at_ms: NOW - 3 * DAY_MS,
            })
        );

        // What the frontend reads.
        let json = serde_json::to_value(ProjectPicture {
            project_slug: "p".into(),
            situation: view,
        })
        .unwrap();
        assert_eq!(json["projectSlug"], "p");
        let s = &json["situation"];
        assert_eq!(s["state"]["state"], "unknown");
        assert_eq!(s["focus"]["setBy"], "drafted");
        assert_eq!(s["commitments"][0]["support"]["state"], "unasked");
        assert_eq!(s["next"]["rung"], "demand");
        assert_eq!(s["next"]["action"]["action"], "look");
        assert_eq!(s["last"]["atMs"], NOW - 3 * DAY_MS);
        assert_eq!(s["last"]["rung"], "focus");
        assert!(s.get("outside").is_none());

        // An expired guess is not shown, and a muted watch's demand is not next.
        let muted = DoppelConfig {
            muted: vec!["pull_requests".into()],
            ..DoppelConfig::default()
        };
        let later = situation_view(&ledger, &muted, &[], NOW + 7 * DAY_MS, 0);
        assert_eq!(later.focus, None);
        assert_eq!(later.next, None);
    }
}
