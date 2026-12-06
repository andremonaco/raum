//! What doppel says and asks once it understands a project (plan 25
//! §3.10, §3.11, §3.13): the overview with the one check question when a
//! study converged (or from the files alone), later notes and gap
//! questions, the owner's answer and "leave out", the lookups an answer
//! allowed, and the read-only settings view. Every check is built by code
//! from parts the files verified; only a click allows one. Every word is
//! code's.

use std::path::Path;

use raum_core::config::{Autonomy, DoppelConfig};
use raum_core::doppel::duty::operate::operate_sight;
use raum_core::doppel::duty::{Duty, DutyKind, Opened, tell};
use raum_core::doppel::sources::{SourceState, SourceView, source_views};
use raum_core::doppel::understanding::recipe::{
    self, Follow, ReleaseObservation, follow, propose_recipe, step_duty, tag_to_read,
};
use raum_core::doppel::understanding::study::kept_hints;
use raum_core::doppel::understanding::{
    CheckAnswer, OverviewContext, PartRef, SightInput, StageSight, UnderstandingView,
    answer_checks, finish_lookup, gap_question, later_note, leave_out, lookups_due,
    open_check_question, overview_due, prepare_overview, stage_sights, understanding_view,
};
use raum_core::doppel::{
    ActivityKind, DutyFilter, Ledger, ProbeStatus, ThreadMessage, ThreadRole, validate_probe,
};
use tauri::{AppHandle, Manager, Runtime};
use tracing::{debug, info, warn};

use super::service::{DoppelService, now_ms};
use super::watch;
use crate::state::AppHandleState;

/// The doppel settings in force for `slug`.
pub(super) fn config_of<R: Runtime>(app: &AppHandle<R>, slug: &str) -> DoppelConfig {
    let state: tauri::State<'_, AppHandleState> = app.state();
    state
        .config_store
        .lock()
        .map(|store| super::config_for_project(&store, slug))
        .unwrap_or_default()
}

/// The project's name as the owner sees it; its slug when it cannot be read.
pub(super) fn project_name<R: Runtime>(app: &AppHandle<R>, slug: &str) -> String {
    let state: tauri::State<'_, AppHandleState> = app.state();
    state
        .config_store
        .lock()
        .ok()
        .and_then(|store| store.effective_project(slug).ok().flatten())
        .map_or_else(|| slug.to_string(), |project| project.name)
}

/// The project's sources as a sight reads them: muted only by what the
/// developer switched off (a mute doppel learned still collects).
fn sources_of(
    svc: &DoppelService,
    slug: &str,
    cfg: &DoppelConfig,
    ledger: &Ledger,
) -> Vec<SourceView> {
    source_views(
        cfg,
        &SourceState::load(&svc.sources_path(slug)),
        |watch| ledger.switched_off(watch),
        watch::local_utc_offset(),
    )
}

/// What doppel sees of each stage of `ledger`'s project now (plan 25
/// §3.9), for a look's prompt and the settings view.
pub(super) fn sights_of(
    svc: &DoppelService,
    slug: &str,
    cfg: &DoppelConfig,
    ledger: &Ledger,
    now: u64,
) -> Vec<StageSight> {
    let sources = sources_of(svc, slug, cfg, ledger);
    let operate = |part: &PartRef<'_>| operate_sight(part, &ledger.knowledge);
    stage_sights(&SightInput {
        ledger,
        sources: &sources,
        observe_off: cfg.observe == Autonomy::Off,
        operate: &operate,
        now_ms: now,
        offset_min: watch::local_utc_offset() / 60,
    })
}

/// A doppel row with `text`.
fn doppel_row(text: &str, now: u64) -> ThreadMessage {
    ThreadMessage {
        at_ms: now,
        role: ThreadRole::Doppel,
        text: text.to_string(),
        ..ThreadMessage::default()
    }
}

/// Post the overview of `slug` when one is due (plan 25 §3.11): in one
/// change the knowledge hands its model topics over, the check question
/// opens, the project becomes ready and the row is written. If the row
/// cannot be written nothing of it is kept, so it is tried again. Returns
/// whether it was posted. `study_again`: the owner asked for this study.
/// `failure`: why the last study failed, for the overview from the files
/// alone.
pub(super) fn post_overview(
    svc: &DoppelService,
    slug: &str,
    cfg: &DoppelConfig,
    project: &str,
    study_again: bool,
    failure: Option<&str>,
) -> bool {
    let state = SourceState::load(&svc.sources_path(slug));
    let offset = watch::local_utc_offset();
    let mut posted = false;
    svc.mutate(slug, |ledger, now| {
        let Some(due) = overview_due(&ledger.understanding, study_again) else {
            return false;
        };
        let sources = source_views(cfg, &state, |watch| ledger.switched_off(watch), offset);
        let hints = kept_hints(ledger);
        let before = ledger.clone();
        let text = prepare_overview(
            ledger,
            due,
            &OverviewContext {
                project,
                failure,
                hints: &hints,
                sources: &sources,
                observe_off: cfg.observe == Autonomy::Off,
                offset_min: offset / 60,
            },
            now,
        );
        match svc.store().append_thread(slug, doppel_row(&text, now)) {
            Ok(row) => {
                ledger.understanding.overview.seq = Some(row.seq);
                posted = true;
                true
            }
            Err(e) => {
                warn!(error = %e, project = slug, "doppel: the overview could not be written");
                *ledger = before;
                false
            }
        }
    });
    if posted {
        info!(project = %slug, "doppel: overview posted");
    }
    posted
}

/// Say what `f` returns, in the same change as what `f` recorded; if the
/// row cannot be written the ledger is left as it was.
fn say(
    svc: &DoppelService,
    slug: &str,
    f: impl FnOnce(&mut Ledger, u64) -> Option<String>,
) -> bool {
    let mut said = false;
    svc.mutate(slug, |ledger, now| {
        let before = ledger.clone();
        let Some(text) = f(ledger, now) else {
            return false;
        };
        match svc.store().append_thread(slug, doppel_row(&text, now)) {
            Ok(_) => {
                said = true;
                true
            }
            Err(e) => {
                warn!(error = %e, project = slug, "doppel: thread append failed");
                *ledger = before;
                false
            }
        }
    });
    said
}

/// When a study ends: the overview if one is due; otherwise, once the
/// project is ready, a note if where it runs, how it is watched or its
/// releases changed, and newly wanted checks (at most weekly). Nothing is
/// asked before the overview.
pub(super) fn after_study(
    svc: &DoppelService,
    slug: &str,
    cfg: &DoppelConfig,
    project: &str,
    study_again: bool,
    failure: Option<&str>,
) {
    if post_overview(svc, slug, cfg, project, study_again, failure) {
        return;
    }
    if !svc.ledger(slug).understanding.ready() {
        return;
    }
    say(svc, slug, |ledger, now| {
        let hints = kept_hints(ledger);
        later_note(ledger, &hints, now)
    });
    open_question(svc, slug, cfg.observe);
}

/// On a scheduled beat: an overview still owed (a study that converged or
/// kept failing before the overview existed), then, once the project is
/// ready, newly wanted checks and at most one gap question.
pub(super) fn on_beat(svc: &DoppelService, slug: &str, cfg: &DoppelConfig, project: &str) {
    post_overview(svc, slug, cfg, project, false, None);
    if !svc.ledger(slug).understanding.ready() {
        return;
    }
    open_question(svc, slug, cfg.observe);
    say(svc, slug, |ledger, now| {
        let hints = kept_hints(ledger);
        gap_question(ledger, &hints, project, now)
    });
}

/// The project's settings view (plan 25 §3.15): read-only.
pub(super) fn view(svc: &DoppelService, slug: &str, cfg: &DoppelConfig) -> UnderstandingView {
    let ledger = svc.ledger(slug);
    let now = now_ms();
    let sights = sights_of(svc, slug, cfg, &ledger, now);
    let studying = svc
        .activity(slug)
        .into_iter()
        .find(|a| a.kind == ActivityKind::Studying)
        .map(|a| {
            a.detail
                .unwrap_or_else(|| "getting to know the project".to_string())
        });
    understanding_view(
        &ledger,
        &sights,
        &kept_hints(&ledger),
        studying,
        now,
        watch::local_utc_offset() / 60,
    )
}

/// The answer was not kept (the ledger could not be saved).
const NOT_SAVED: &str = "That answer was not saved. Try again.";
/// The question is not the open one.
const NOT_OPEN: &str = "That question is no longer open.";

/// Open the check question for `slug` when one is due: after its study
/// converged, and later at most weekly, while observing is not off.
/// Returns whether one was opened.
pub(super) fn open_question(svc: &DoppelService, slug: &str, observe: Autonomy) -> bool {
    let mut opened = false;
    svc.mutate(slug, |ledger, now| {
        opened = open_check_question(ledger, observe == Autonomy::Off, now).is_some();
        opened
    });
    if opened {
        info!(project = %slug, "doppel: check question opened");
    }
    opened
}

/// The owner's click on the check question: Allow (what is not left out)
/// or Not these. Posts the code-made line in the thread.
pub(super) fn answer(
    svc: &DoppelService,
    slug: &str,
    question_id: &str,
    allow: bool,
) -> Result<(), String> {
    let answer = if allow {
        CheckAnswer::Allow
    } else {
        CheckAnswer::NotThese
    };
    let mut outcome = None;
    svc.mutate(slug, |ledger, now| {
        outcome = answer_checks(ledger, question_id, answer, now).ok();
        outcome.is_some()
    });
    let Some(outcome) = outcome else {
        return Err(NOT_OPEN.to_string());
    };
    // Still open after the save: it was not kept, so no line.
    if svc
        .ledger(slug)
        .understanding
        .question
        .is_some_and(|q| q.id == question_id)
    {
        return Err(NOT_SAVED.to_string());
    }
    svc.post(slug, ThreadRole::Event, &outcome.line, None);
    super::learning::clicked(
        svc,
        slug,
        question_id,
        "the checks doppel asked to run",
        if allow { "allow" } else { "deny" },
    );
    Ok(())
}

/// Leave one item out of the open question (the ⋯ menu; a chat turn may
/// do the same through plan 50's effect).
pub(super) fn leave_out_item(
    svc: &DoppelService,
    slug: &str,
    question_id: &str,
    key: &str,
) -> Result<(), String> {
    let mut left = Err(NOT_OPEN.to_string());
    svc.mutate(slug, |ledger, _| {
        left = leave_out(ledger, question_id, key)
            .map(|_| ())
            .map_err(|_| NOT_OPEN.to_string());
        left.is_ok()
    });
    left
}

/// A click on one check in the project's settings (plan 25 §3.10). Taking
/// one back always works. Allowing works only for one the owner said no to
/// before, while it still passes the read-only test: a check doppel
/// proposes is asked in the chat's question, the only way one is first
/// allowed. Nothing puts a check back up for asking; doppel asks itself.
pub(super) fn set_probe(
    svc: &DoppelService,
    slug: &str,
    id: &str,
    status: ProbeStatus,
) -> Result<(), String> {
    let mut result = Err("That check is gone.".to_string());
    let mut purpose = String::new();
    svc.mutate(slug, |ledger, _| {
        let Some(probe) = ledger.knowledge.probes.iter().find(|p| p.id == id) else {
            return false;
        };
        purpose.clone_from(&probe.purpose);
        result = match (status, probe.status) {
            (ProbeStatus::Denied, _) => Ok(()),
            (ProbeStatus::Allowed, ProbeStatus::Allowed) => Ok(()),
            (ProbeStatus::Allowed, ProbeStatus::Proposed) => {
                Err("doppel asks about that check in the chat. Answer it there.".to_string())
            }
            (ProbeStatus::Allowed, ProbeStatus::Denied) => {
                match (&probe.paused, validate_probe(&probe.command)) {
                    (Some(why), _) => Err(format!("That check is paused: {why}.")),
                    (None, Err(_)) => {
                        Err("That check no longer passes the read-only test.".to_string())
                    }
                    (None, Ok(_)) => Ok(()),
                }
            }
            (ProbeStatus::Proposed, _) => Err("doppel asks for checks itself.".to_string()),
        };
        result.is_ok() && ledger.knowledge.set_probe_status(id, status)
    });
    if result.is_ok() {
        let verdict = if status == ProbeStatus::Allowed {
            "allow"
        } else {
            "deny"
        };
        super::learning::clicked(svc, slug, id, &purpose, verdict);
    }
    result
}

/// Run the lookups the owner allowed, once each, through the bounded
/// read-only runner (plan 25 §3.10). The output is kept only as one value
/// that passes the charset; anything else becomes the part's reason.
pub(super) async fn run_lookups(svc: &DoppelService, slug: &str, root: &Path) {
    for lookup in lookups_due(&svc.ledger(slug)) {
        let (exit, output) = match validate_probe(&lookup.command) {
            Ok(argv) => match watch::run_readonly(root, &argv).await {
                Ok(ran) => ran,
                Err(e) => (None, e),
            },
            Err(e) => (None, e),
        };
        let mut result = Ok(());
        svc.mutate(slug, |ledger, now| {
            result = finish_lookup(ledger, &lookup.id, exit, &output, now);
            true
        });
        debug!(project = %slug, lookup = %lookup.id, ?result, "doppel: lookup ran");
    }
}

#[cfg(test)]
mod tests {
    use raum_core::doppel::Origin;
    use raum_core::doppel::understanding::{CheckKind, EntryDraft, Part, parse_slot};

    use super::*;

    fn service_with_part() -> (tempfile::TempDir, DoppelService) {
        let dir = tempfile::tempdir().unwrap();
        let svc = DoppelService::with_root(dir.path());
        svc.mutate("p", |ledger, now| {
            ledger.understanding.round.converged_ms = now;
            ledger
                .understanding
                .add(
                    EntryDraft {
                        slot: parse_slot("deploy.targets").unwrap(),
                        text: "Runs on Fly as shop-web".into(),
                        absent: false,
                        cites: vec![raum_core::doppel::understanding::Cite::File {
                            path: "fly.toml".into(),
                            line: 1,
                            quote: "app = \"shop-web\"".into(),
                            blob: "b".into(),
                        }],
                        part: Some(Part {
                            provider: "fly".into(),
                            name: "shop-web".into(),
                            ..Part::default()
                        }),
                    },
                    Origin::ModelFromProject,
                    now,
                )
                .is_ok()
        });
        (dir, svc)
    }

    #[test]
    fn the_question_opens_once_and_a_click_answers_it_with_a_line() {
        let (_dir, svc) = service_with_part();
        assert!(!open_question(&svc, "p", Autonomy::Off));
        assert!(open_question(&svc, "p", Autonomy::Ask));
        assert!(!open_question(&svc, "p", Autonomy::Ask), "one open");
        let q = svc.ledger("p").understanding.question.unwrap();
        assert_eq!(q.items[0].kind, CheckKind::Status);
        assert_eq!(
            leave_out_item(&svc, "p", "qold", &q.items[0].key),
            Err(NOT_OPEN.to_string())
        );
        assert_eq!(answer(&svc, "p", "qold", true), Err(NOT_OPEN.to_string()));
        answer(&svc, "p", &q.id, true).unwrap();
        let ledger = svc.ledger("p");
        assert_eq!(ledger.knowledge.probes[0].status, ProbeStatus::Allowed);
        // The status check, and counting the app's errors (plan 60 P6.10).
        assert_eq!(
            ledger
                .knowledge
                .allowed_targets()
                .map(|t| t.label.as_str())
                .collect::<Vec<_>>(),
            ["fly app shop-web"]
        );
        let thread = svc.thread("p", 10);
        assert_eq!(thread.last().unwrap().text, "Allowed 2 checks.");
        assert_eq!(thread.last().unwrap().role, ThreadRole::Event);
    }

    #[test]
    fn a_settings_click_never_allows_a_check_the_question_asks() {
        let (_dir, svc) = service_with_part();
        assert!(open_question(&svc, "p", Autonomy::Ask));
        let id = svc.ledger("p").knowledge.probes[0].id.clone();
        let allowed = |svc: &DoppelService| svc.ledger("p").knowledge.probes[0].status;
        assert!(set_probe(&svc, "p", &id, ProbeStatus::Allowed).is_err());
        assert_eq!(allowed(&svc), ProbeStatus::Proposed);
        assert!(set_probe(&svc, "p", &id, ProbeStatus::Proposed).is_err());
        // Taking it back works; allowing again what was declined does, by a
        // click, while it passes the read-only test.
        set_probe(&svc, "p", &id, ProbeStatus::Denied).unwrap();
        assert_eq!(allowed(&svc), ProbeStatus::Denied);
        set_probe(&svc, "p", &id, ProbeStatus::Allowed).unwrap();
        assert_eq!(allowed(&svc), ProbeStatus::Allowed);
        set_probe(&svc, "p", &id, ProbeStatus::Denied).unwrap();
        svc.mutate("p", |ledger, _| {
            ledger.knowledge.probes[0].command = "fly deploy -a shop-web".into();
            true
        });
        assert!(set_probe(&svc, "p", &id, ProbeStatus::Allowed).is_err());
        assert_eq!(allowed(&svc), ProbeStatus::Denied);
        assert!(set_probe(&svc, "p", "gone", ProbeStatus::Denied).is_err());
    }

    #[test]
    fn the_overview_row_is_written_once_with_its_question() {
        let (_dir, svc) = service_with_part();
        let cfg = DoppelConfig::default();
        assert!(post_overview(&svc, "p", &cfg, "shop", false, None));
        let ledger = svc.ledger("p");
        assert!(ledger.understanding.ready());
        let q = ledger
            .understanding
            .question
            .as_ref()
            .expect("asked with the overview");
        assert_eq!(q.items[0].command, "fly status -a shop-web");
        let thread = svc.thread("p", 10);
        assert_eq!(thread.len(), 1);
        assert_eq!(thread[0].role, ThreadRole::Doppel);
        assert!(
            thread[0]
                .text
                .starts_with("I looked shop over. This is how I understand it.")
        );
        assert_eq!(ledger.understanding.overview.seq, Some(thread[0].seq));
        // Once; a beat or a later study says nothing more.
        assert!(!post_overview(&svc, "p", &cfg, "shop", false, None));
        after_study(&svc, "p", &cfg, "shop", false, None);
        on_beat(&svc, "p", &cfg, "shop");
        assert_eq!(svc.thread("p", 10).len(), 1);
        // Study again: a fresh one.
        assert!(post_overview(&svc, "p", &cfg, "shop", true, None));
        assert_eq!(svc.thread("p", 10).len(), 2);
    }

    #[test]
    fn a_study_that_keeps_failing_ends_in_an_overview_from_the_files() {
        let (_dir, svc) = service_with_part();
        let cfg = DoppelConfig::default();
        svc.mutate("p", |ledger, _| {
            ledger.understanding.round.converged_ms = 0;
            ledger.understanding.round.failed = 2;
            true
        });
        after_study(
            &svc,
            "p",
            &cfg,
            "shop",
            false,
            Some("the model did not answer"),
        );
        assert!(svc.thread("p", 10).is_empty());
        assert!(!svc.ledger("p").understanding.ready());
        svc.mutate("p", |ledger, _| {
            ledger.understanding.round.failed = 3;
            true
        });
        after_study(
            &svc,
            "p",
            &cfg,
            "shop",
            false,
            Some("the model did not answer"),
        );
        let thread = svc.thread("p", 10);
        assert!(
            thread[0].text.starts_with(
                "I could not finish reading shop (the model did not answer). This is what its \
                 files show."
            ),
            "{}",
            thread[0].text
        );
        let ledger = svc.ledger("p");
        assert!(ledger.understanding.ready());
        assert!(ledger.understanding.overview.files_only);
    }

    #[test]
    fn checks_off_overview_asks_nothing_now_or_on_a_beat() {
        let (_dir, svc) = service_with_part();
        let cfg = DoppelConfig {
            observe: Autonomy::Off,
            ..DoppelConfig::default()
        };
        // Checks off: the overview says so and nothing is asked, now or on
        // a beat.
        assert!(post_overview(&svc, "p", &cfg, "shop", false, None));
        on_beat(&svc, "p", &cfg, "shop");
        assert!(svc.ledger("p").understanding.question.is_none());
        assert!(
            svc.thread("p", 10)[0].text.ends_with(
                "Checks are switched off for this project, so I will not ask to run any."
            )
        );
    }
}

// ---- Release recipes (plan 25 §3.18) ---------------------------------------

#[cfg(test)]
mod recipe_tests;

/// The tag a live recipe duty follows.
fn followed_tag(duty: &Duty) -> Option<&str> {
    duty.detail.get("tag").and_then(serde_json::Value::as_str)
}

/// On a scheduled beat, after the inventory: read the newest release when
/// a recipe wants it (one to follow against the approved steps, or one to
/// learn from after the overview), at most every 20 minutes. Code only and
/// free: two `gh` calls through the shared limit, no model.
pub(super) async fn recipes_on_beat(svc: &DoppelService, slug: &str, root: &Path) {
    let now = now_ms();
    let ledger = svc.ledger(slug);
    let live = svc.store().duties(slug, DutyFilter::Live);
    let following = live
        .iter()
        .filter(|d| d.kind == DutyKind::Recipe)
        .find_map(followed_tag);
    let Some(tag) = tag_to_read(
        &ledger.understanding,
        &ledger.situation.inventory.newest_tag,
        following,
        now,
    ) else {
        return;
    };
    let read = super::situation::release_of_tag(root, &tag).await;
    svc.mutate(slug, |ledger, _| {
        ledger.understanding.recipe_read_ms = now;
        true
    });
    match read {
        Ok(obs) => settle_recipes(svc, slug, &obs, now),
        Err(why) => debug!(project = %slug, %tag, %why, "doppel: release not read for its recipe"),
    }
}

/// What one release read changes: the release is followed against the
/// approved steps (its duty opened, stepped, and what broke told once; a
/// release that held gets a quiet line), and a release that went well
/// proposes a recipe (or an update for a renamed workflow) for the owner's
/// click. The tag is done with once it held, broke, or will not change.
pub(super) fn settle_recipes(svc: &DoppelService, slug: &str, obs: &ReleaseObservation, now: u64) {
    let ledger = svc.ledger(slug);
    let u = &ledger.understanding;
    let mut done = false;
    if let Some(recipe) = u.approved_recipe().filter(|r| r.fits(&obs.tag)).cloned() {
        let store = svc.store();
        let duty = match store.open_duty(slug, recipe::new_duty(&recipe, &obs.tag, now), now) {
            Ok(Opened::New(d) | Opened::Existing(d)) => d,
            Ok(Opened::Refused(why)) => {
                warn!(project = %slug, why, "doppel: release not followed");
                return;
            }
            Err(e) => {
                warn!(error = %e, project = %slug, "doppel: release not followed");
                return;
            }
        };
        if duty.state.is_live() {
            let how = follow(&recipe, obs, now);
            if let Some(next) = step_duty(&duty, &how, obs, now) {
                match store.update_duty(slug, &duty.id, now, |d| {
                    *d = next.clone();
                    true
                }) {
                    Ok(Some(after)) => {
                        if let Some(told) = tell(Some(&duty), &after, now) {
                            svc.post_tell(slug, &told);
                        }
                    }
                    Ok(None) => {}
                    Err(e) => warn!(error = %e, project = %slug, "doppel: release duty not saved"),
                }
            }
            match how {
                Follow::Held => {
                    svc.mutate(slug, |ledger, _| {
                        recipe::held(&mut ledger.understanding, &recipe.id, obs);
                        true
                    });
                    let line = format!("{} was released the usual way.", obs.tag);
                    svc.post(slug, ThreadRole::Event, &line, None);
                    done = true;
                }
                Follow::Broke { .. } => done = true,
                Follow::Holding { .. } => {}
            }
        } else {
            done = true;
        }
    }
    let proposed = if u.ready() {
        propose_recipe(obs, &u.recipes, now)
    } else {
        None
    };
    let settled = done || proposed.is_some() || obs.settled(now);
    if proposed.is_none() && !settled {
        return;
    }
    let tag = obs.tag.clone();
    svc.mutate(slug, |ledger, _| {
        let u = &mut ledger.understanding;
        if let Some(recipe) = proposed {
            info!(project = %slug, %tag, "doppel: release steps proposed");
            recipe::keep(u, recipe);
        }
        u.recipe_tag.clone_from(&tag);
        true
    });
}

/// The owner's click under the release steps doppel proposed: Allow (later
/// releases are checked against them) or Not this one. Posts the
/// code-made line. The only way a recipe is approved.
pub(super) fn answer_recipe(
    svc: &DoppelService,
    slug: &str,
    recipe_id: &str,
    allow: bool,
) -> Result<(), String> {
    let mut line = None;
    let mut learned_from = String::new();
    svc.mutate(slug, |ledger, now| {
        if let Some(r) = ledger
            .understanding
            .recipes
            .iter()
            .find(|r| r.id == recipe_id)
        {
            learned_from.clone_from(&r.learned_from);
        }
        line = recipe::answer(&mut ledger.understanding, recipe_id, allow, now)
            .ok()
            .map(|a| a.change.line);
        line.is_some()
    });
    let Some(line) = line else {
        return Err(NOT_OPEN.to_string());
    };
    if svc
        .ledger(slug)
        .understanding
        .proposed_recipe()
        .is_some_and(|r| r.id == recipe_id)
    {
        return Err(NOT_SAVED.to_string());
    }
    svc.post(slug, ThreadRole::Event, &line, None);
    super::learning::clicked(
        svc,
        slug,
        recipe_id,
        &format!("the release steps learned from {learned_from}"),
        if allow { "allow" } else { "deny" },
    );
    Ok(())
}
