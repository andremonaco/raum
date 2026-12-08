//! evolve's sync, material and click (plan 60 §3.4,
//! `raum_core::doppel::duty::evolve`). After each beat the sync drops an
//! exploration that no longer stands and opens one when the focus, research
//! and the pace say one is due. Before its step, [`material`] reads the
//! project's commitments and what not to bring again; after it,
//! [`after_answer`] stamps when it ran and journals what it found. ⋯ Explore
//! ([`act`]) runs the stronger exploration as the developer's click: the
//! one way an exploration reads the web.

use std::collections::BTreeMap;
use std::path::Path;

use raum_core::config::DoppelConfig;
use raum_core::doppel::duty::evolve::{
    self, ACTION_EXPLORE, EvolveDetail, EvolveInput, EvolveRun, ExploreMaterial,
};
use raum_core::doppel::duty::work::{self, Material};
use raum_core::doppel::duty::{Duty, Opened};
use raum_core::doppel::{
    DutyFilter, DutyKind, JournalEntry, JournalKind, Ledger, Pace, WATCH_IDEAS,
};
use tauri::{AppHandle, Runtime};
use tracing::{debug, warn};

use super::super::service::{DoppelService, Research, approved_playbook, now_ms, skip_text};
use super::super::watch;

/// `ideas` is switched off, by the developer or learned: what also stops
/// the kind's step.
fn muted(ledger: &Ledger, cfg: &DoppelConfig) -> bool {
    ledger.is_muted(WATCH_IDEAS) || cfg.is_muted(WATCH_IDEAS)
}

/// Bring the project's explorations up to this beat. Code only, at any
/// pace: the old `last_ideas_ms` is read once; with `ideas` switched off
/// every live exploration ends; one that no longer stands is dropped; and
/// when none is live and [`evolve::evolve_plan`] says one is due, it is
/// opened, waiting for its step.
pub(super) fn sync(svc: &DoppelService, slug: &str, cfg: &DoppelConfig, pace: Pace, now: u64) {
    if svc.ledger(slug).work.evolve_done_ms.is_none() {
        svc.mutate(slug, |ledger, _| {
            let last = ledger.last_ideas_ms;
            evolve::seed_done(&mut ledger.work, last)
        });
    }
    let ledger = svc.ledger(slug);
    let store = svc.store();
    let all: Vec<Duty> = store
        .duties(slug, DutyFilter::All)
        .into_iter()
        .filter(|d| d.kind == DutyKind::Evolve)
        .collect();
    let live = all.iter().filter(|d| d.state.is_live());
    if muted(&ledger, cfg) {
        for duty in live {
            let _ = store.update_duty(slug, &duty.id, now, |d| {
                work::drop_muted(d);
                true
            });
        }
        return;
    }
    let focus = ledger.situation.live_focus(now);
    let input = EvolveInput {
        focus,
        ideas_days: cfg.ideas_days,
        research: cfg.research,
        muted: false,
        ready: ledger.understanding.ready(),
        last_done_ms: ledger
            .work
            .evolve_done_ms
            .unwrap_or(0)
            .max(evolve::dropped_ms(&all)),
        last_offer_ms: ledger.work.evolve_last_offer_ms,
        pace,
        now_ms: now,
    };
    let eligible = evolve::eligible(&input);
    let mut standing = 0;
    for duty in live {
        match evolve::stale(duty, focus, eligible, cfg.ideas_days, now) {
            Some(why) => {
                let _ = store.update_duty(slug, &duty.id, now, |d| {
                    work::drop(d, why);
                    true
                });
            }
            None => standing += 1,
        }
    }
    if standing > 0 {
        return;
    }
    let Some(run) = evolve::evolve_plan(&input) else {
        return;
    };
    let offset_min = watch::local_utc_offset() / 60;
    if let Some(new) = evolve::opens(run, focus, offset_min, now) {
        match store.open_duty(slug, new, now) {
            Ok(Opened::New(_) | Opened::Existing(_)) => {}
            Ok(Opened::Refused(why)) => {
                debug!(why, project = slug, "doppel: exploration not opened");
            }
            Err(e) => warn!(error = %e, project = slug, "doppel: exploration not opened"),
        }
    }
}

/// What an exploration's step is shown besides its duty: the project's
/// commitments, the titles it must not bring again, the standing
/// instructions and lessons, and the playbook.
pub(super) fn material(svc: &DoppelService, slug: &str, root: &Path) -> Material {
    let ledger = svc.ledger(slug);
    let now = now_ms();
    let offset_min = watch::local_utc_offset() / 60;
    Material::Explore(Box::new(ExploreMaterial {
        project: root
            .file_name()
            .map_or_else(|| slug.to_string(), |n| n.to_string_lossy().into_owned()),
        root: root.to_string_lossy().into_owned(),
        commitments: evolve::commitment_lines(&ledger.situation, now, offset_min),
        memory: raum_core::doppel::explore_memory(&ledger),
        playbook: raum_core::doppel::playbook_section(&approved_playbook(root, &ledger)),
        offset_min,
        files: BTreeMap::new(),
    }))
}

/// An exploration's step answered and its answer was taken: the cadence
/// counts from now (the offer's, or the exploration's), and what it found
/// is journalled as an `ideas` fact, for a look to read.
pub(super) fn after_answer(svc: &DoppelService, slug: &str, duty: &Duty) {
    let run = EvolveDetail::of(duty).run;
    svc.mutate(slug, |ledger, now| {
        match run {
            EvolveRun::Offer => ledger.work.evolve_last_offer_ms = now,
            EvolveRun::Strong => ledger.work.evolve_done_ms = Some(now),
        }
        true
    });
    if let Some(text) = evolve::journal_text(duty) {
        svc.append_journal(
            slug,
            JournalEntry {
                at_ms: now_ms(),
                kind: JournalKind::Fact,
                session: WATCH_IDEAS.to_string(),
                text,
                ..JournalEntry::default()
            },
        );
    }
}

/// The developer clicked ⋯ Explore: the stronger agent explores now, with
/// the web, as their click (it bypasses the duty's caps, never research
/// switched off). Trust counts the click like an investigation they asked
/// for. A run that does not start puts the exploration back for the next
/// click, saying why.
pub(super) fn act<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    slug: &str,
    duty: &Duty,
    action: &str,
) -> Result<String, String> {
    if action != ACTION_EXPLORE {
        return Err(duty.settle_refusal().to_string());
    }
    let now = now_ms();
    let mut began = false;
    svc.store()
        .update_duty(slug, &duty.id, now, |d| {
            began = evolve::begin_explore(d);
            began
        })
        .map_err(|e| e.to_string())?;
    if !began {
        return Err("It is being explored already.".to_string());
    }
    svc.mutate(slug, |ledger, _| {
        ledger.work.explore_clicks = ledger.work.explore_clicks.saturating_add(1);
        true
    });
    let (svc, handle, slug, id) = (svc.clone(), app.clone(), slug.to_string(), duty.id.clone());
    tauri::async_runtime::spawn(async move {
        let started = svc
            .research(&handle, &slug, Research::Explore(id.clone()), true)
            .await;
        if let Err(skip) = started {
            debug!(?skip, project = %slug, "doppel: exploration did not start");
            let now = now_ms();
            let _ = svc.store().update_duty(&slug, &id, now, |d| {
                evolve::explore_failed(d, skip_text(skip), now);
                true
            });
            super::super::notify(&handle, &slug);
        }
    });
    Ok("Exploring now. What it finds comes to the chat.".to_string())
}
