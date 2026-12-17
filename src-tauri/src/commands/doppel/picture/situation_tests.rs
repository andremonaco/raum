//! Where a project stands, in its picture (plan 30, P3.7).

use raum_core::doppel::model::FactState;
use raum_core::doppel::situation::{Action, FocusSource, ObservedRelease, Rung};
use raum_core::doppel::{RunRecord, WorkKind};

use super::*;

const NOW: u64 = 1_796_385_600_000; // 4 Dec 2026, 12:00 UTC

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
    // Before the project's overview only due work would start: nothing next.
    assert_eq!(
        situation_view(&ledger, &cfg, &[], NOW, 0, Vec::new()).next,
        None
    );
    ledger.understanding.overview.shown_ms = NOW - 2 * DAY_MS;
    let view = situation_view(&ledger, &cfg, &[], NOW, 0, Vec::new());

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

    // The picture carries it, as the frontend reads it.
    let picture = picture("p", &ledger, &cfg, &[], NOW, 0, Vec::new());
    assert_eq!(picture.situation, view);
    let json = serde_json::to_value(picture).unwrap();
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
    let later = situation_view(&ledger, &muted, &[], NOW + 7 * DAY_MS, 0, Vec::new());
    assert_eq!(later.focus, None);
    assert_eq!(later.next, None);
}
