//! Learned responsibilities and reply detail, replayed through the store
//! (enable-proactive-doppel, tasks 4.1–4.7): three investigations the owner
//! asked for make one question, only their click on what they saw accepts
//! it, and the next failure of that workflow is investigated once, decided
//! again right before it starts. A project's reply detail stays there
//! unless the owner shares the choice.

use std::collections::BTreeMap;

use super::*;
use raum_core::doppel::duty::{NewDuty, Opened};
use raum_core::doppel::learning::{act_on_card, click_on_card};
use raum_core::doppel::workflow::{CiObservation, Disposition, RunRef, Seen, WorkflowRef};
use raum_core::doppel::{DutyState, ItemStatus, JournalEntry, JournalKind, PromptAuthor};

const SLUG: &str = "p";
const OTHER: &str = "q";
const KEY: &str = "ci:ci";
const REPO_ID: &str = "R_kgDOAbc";
const WORKFLOW_ID: u64 = 77;
const MINUTE: u64 = 60 * 1000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
const REPORT: &str = "The job ran out of time.\nDECISION: fix — raise the timeout";

fn service() -> (tempfile::TempDir, DoppelService) {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    (dir, svc)
}

/// doppel is on here, with investigations on their own as `research` says.
fn cfg(research: Autonomy) -> DoppelConfig {
    DoppelConfig {
        enabled: true,
        research,
        ..DoppelConfig::default()
    }
}

/// A month back: every date of a replay lies in the past, and the
/// examples are well within their window.
fn base() -> u64 {
    now_ms() - 10 * DAY
}

fn workflow() -> WorkflowRef {
    WorkflowRef {
        repo_id: REPO_ID.into(),
        repo: "acme/app".into(),
        workflow_id: WORKFLOW_ID,
        workflow: "ci".into(),
        branch: "main".into(),
    }
}

/// What a beat's CI poll read: `ci`'s newest finished run, or no finished
/// run at all.
fn polled(run: Option<(u64, bool)>) -> WatchReport {
    let mut workflows = BTreeMap::new();
    if let Some((run_id, failing)) = run {
        workflows.insert(
            KEY.to_string(),
            Seen::Run {
                workflow: workflow(),
                run: RunRef {
                    run_id,
                    head_sha: format!("{run_id:07}abcdef"),
                    url: format!("https://github.com/acme/app/actions/runs/{run_id}"),
                    event: "push".into(),
                },
                failing,
            },
        );
    }
    WatchReport {
        ci: Some(CiObservation {
            repo_id: REPO_ID.into(),
            repo: "acme/app".into(),
            default_branch: "main".into(),
            workflows,
        }),
        ..WatchReport::default()
    }
}

/// CI starts failing at `at`: the beat opens the condition and binds run
/// `run_id` to it. Returns the incident's id (the condition's).
fn fail(svc: &DoppelService, run_id: u64, at: u64) -> String {
    let opened = svc
        .store()
        .open_duty(
            SLUG,
            NewDuty {
                kind: DutyKind::Condition,
                subject: KEY.into(),
                title: "CI failing: ci".into(),
                state: DutyState::Open,
                created_at_ms: Some(at),
                observed_at_ms: at,
                ..NewDuty::default()
            },
            at,
        )
        .unwrap();
    let Opened::New(duty) = opened else {
        panic!("the condition was not opened");
    };
    assert!(observe(
        svc.store(),
        SLUG,
        &polled(Some((run_id, true))),
        at + MINUTE
    ));
    duty.id
}

/// CI passes again at `at`: the condition is done, the incident recovered.
fn recover(svc: &DoppelService, incident: &str, at: u64) {
    svc.store()
        .update_duty(SLUG, incident, at, |d| {
            d.state = DutyState::Done;
            true
        })
        .unwrap();
    assert!(observe(
        svc.store(),
        SLUG,
        &polled(Some((9_999, false))),
        at
    ));
}

/// A card about the failing workflow, as the CI watch's report makes it.
fn card(svc: &DoppelService, id: &str, at: u64) {
    svc.mutate(SLUG, |ledger, _| {
        ledger.items.push(DoppelItem {
            id: id.into(),
            title: "Workflow ci is failing on main".into(),
            status: ItemStatus::Open,
            watch: Some(WATCH_CI.into()),
            sources: vec![KEY.into()],
            created_at_ms: at,
            updated_at_ms: at,
            ..DoppelItem::default()
        });
        true
    });
}

fn set_card(svc: &DoppelService, id: &str, change: impl FnOnce(&mut DoppelItem)) {
    svc.mutate(SLUG, |ledger, _| {
        let Some(item) = ledger.item_mut(id) else {
            return false;
        };
        change(item);
        true
    });
}

fn card_of(svc: &DoppelService, id: &str) -> DoppelItem {
    svc.ledger(SLUG)
        .items
        .into_iter()
        .find(|i| i.id == id)
        .expect("the card")
}

/// The owner clicks Investigate on card `id` at `at`.
fn click(svc: &DoppelService, id: &str, at: u64) {
    let episode = click_on_card(&svc.ledger(SLUG), id, "research", at);
    svc.store().append_episode(SLUG, &episode).unwrap();
}

/// The owner had failure `n`'s card investigated: their click, then the
/// investigation's decision.
fn owner_investigates(svc: &DoppelService, n: u64, at: u64) -> String {
    let id = format!("card{n}");
    card(svc, &id, at);
    click(svc, &id, at + MINUTE);
    svc.record_decision(SLUG, &id, REPORT, false, at + 2 * MINUTE);
    assert!(
        investigation_finished(svc, SLUG, &id, true, true, at + 2 * MINUTE),
        "card {n} made no example"
    );
    id
}

/// Three failures of `ci`, each investigated at the owner's request and
/// each recovered, its card done. Identities are recorded from `base` on.
fn three_examples(svc: &DoppelService, base: u64) {
    assert!(!observe(svc.store(), SLUG, &polled(None), base));
    for n in 1..=3u64 {
        let at = base + (2 * n - 1) * DAY;
        let incident = fail(svc, 100 + n, at);
        let id = owner_investigates(svc, n, at + 10 * MINUTE);
        recover(svc, &incident, at + HOUR);
        set_card(svc, &id, |i| i.status = ItemStatus::Done);
    }
}

/// The question asked, and accepted with the owner's click. Returns the
/// responsibility's id.
fn adopted(svc: &DoppelService, base: u64) -> String {
    three_examples(svc, base);
    assert!(evaluate(
        svc,
        SLUG,
        &cfg(Autonomy::Auto),
        "acme",
        base + 6 * DAY
    ));
    let row = svc.store().workflow_responsibilities(SLUG).pop().unwrap();
    answer(
        svc,
        SLUG,
        &row.id,
        ResponsibilityAction::Adopt,
        Some(row.revision),
        base + 7 * DAY,
    )
    .unwrap();
    row.id
}

fn gate<'a>(cfg: &'a DoppelConfig, ledger: &'a Ledger, now: u64) -> Gate<'a> {
    Gate {
        cfg,
        ledger,
        budget_ok: true,
        now,
    }
}

/// The picker starts the failure `incident` (what `start` decides, with
/// the reservation).
fn take(svc: &DoppelService, cfg: &DoppelConfig, incident: &str, now: u64) -> Prepared {
    let ledger = svc.ledger(SLUG);
    dispatch(svc, SLUG, incident, &gate(cfg, &ledger, now), true)
}

fn bind(svc: &DoppelService, rid: &str, incident: &str, at: u64) -> bool {
    svc.store()
        .workflow_bind_attempt(SLUG, &format!("auto:{rid}:{incident}"), 42, at)
        .unwrap()
}

fn runs(svc: &DoppelService) -> Vec<WorkflowRun> {
    svc.store().workflow_runs(SLUG)
}

// ---- learning and asking ---------------------------------------------------

#[test]
fn three_investigations_the_owner_asked_for_make_one_question_in_the_chat() {
    let (_dir, svc) = service();
    let base = base();
    three_examples(&svc, base);
    let examples = svc.store().workflow_examples(SLUG);
    assert_eq!(examples.len(), 3);
    assert!(examples.iter().all(|e| {
        e.disposition == Disposition::Eligible
            && e.verdict == "fix"
            && matches!(e.request, Some(Cited::Episode(_)))
            && e.workflow.scope() == workflow().scope()
    }));
    // Where investigations wait for a click, nothing would be saved.
    assert!(!evaluate(
        &svc,
        SLUG,
        &cfg(Autonomy::Ask),
        "acme",
        base + 6 * DAY
    ));
    assert!(svc.store().workflow_responsibilities(SLUG).is_empty());

    assert!(evaluate(
        &svc,
        SLUG,
        &cfg(Autonomy::Auto),
        "acme",
        base + 6 * DAY
    ));
    let rows = svc.store().workflow_responsibilities(SLUG);
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.status, Status::Offered);
    let thread = svc.thread(SLUG, 50);
    let question = thread
        .iter()
        .find(|m| Some(m.seq) == row.message_seq)
        .expect("the question is posted and bound");
    assert_eq!(question.role, ThreadRole::Doppel);
    assert_eq!(question.text, row.question);
    assert!(
        question.text.starts_with(
            "In acme, you asked me to investigate failures of `ci` on `main` 3 times:"
        ),
        "{}",
        question.text
    );
    for run in ["run 101", "run 102", "run 103", "I fix nothing"] {
        assert!(question.text.contains(run), "{run}: {}", question.text);
    }
    // Asked once: the next beat asks nothing more.
    let posted = thread.len();
    assert!(!evaluate(
        &svc,
        SLUG,
        &cfg(Autonomy::Auto),
        "acme",
        base + 6 * DAY + HOUR
    ));
    assert_eq!(svc.thread(SLUG, 50).len(), posted);
    // Its evidence is the question's alone.
    let reserved: BTreeSet<String> = ["card1", "card2", "card3"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(reserved_items(svc.store(), SLUG), reserved);
    // A question changes nothing by itself.
    assert!(candidates(svc.store(), SLUG, base + 6 * DAY, 0).is_empty());
}

#[test]
fn doppels_own_investigation_of_such_a_failure_means_no_question() {
    let (_dir, svc) = service();
    let base = base();
    three_examples(&svc, base);
    let own = act_on_card(
        &svc.ledger(SLUG),
        "card2",
        Actor::Doppel,
        "research",
        None,
        base + 3 * DAY + 20 * MINUTE,
    );
    svc.store().append_episode(SLUG, &own).unwrap();
    assert!(!evaluate(
        &svc,
        SLUG,
        &cfg(Autonomy::Auto),
        "acme",
        base + 6 * DAY
    ));
    assert!(svc.store().workflow_responsibilities(SLUG).is_empty());
}

#[test]
fn a_start_doppel_made_or_a_card_from_outside_text_is_no_example() {
    let (_dir, svc) = service();
    let base = base();
    assert!(!observe(svc.store(), SLUG, &polled(None), base));
    fail(&svc, 101, base + DAY);
    // doppel started it.
    card(&svc, "auto", base + DAY + MINUTE);
    svc.record_decision(SLUG, "auto", REPORT, false, base + DAY + 2 * MINUTE);
    assert!(!investigation_finished(
        &svc,
        SLUG,
        "auto",
        false,
        true,
        base + DAY + 2 * MINUTE
    ));
    // The owner asked, but the card came from outside text.
    card(&svc, "pasted", base + DAY + 3 * MINUTE);
    set_card(&svc, "pasted", |i| i.outside_input = true);
    click(&svc, "pasted", base + DAY + 4 * MINUTE);
    svc.record_decision(SLUG, "pasted", REPORT, false, base + DAY + 5 * MINUTE);
    assert!(!investigation_finished(
        &svc,
        SLUG,
        "pasted",
        true,
        true,
        base + DAY + 5 * MINUTE
    ));
    // An investigation that ended without its decision recorded.
    card(&svc, "failed", base + DAY + 6 * MINUTE);
    click(&svc, "failed", base + DAY + 7 * MINUTE);
    assert!(!investigation_finished(
        &svc,
        SLUG,
        "failed",
        true,
        false,
        base + DAY + 8 * MINUTE
    ));
    assert!(svc.store().workflow_examples(SLUG).is_empty());
    let requests = requests_in(svc.store(), SLUG, "failed", base + DAY + 8 * MINUTE);
    assert_eq!(requests.len(), 1, "the click itself is the owner's request");
}

#[test]
fn only_the_owners_click_on_what_they_saw_accepts_it() {
    let (_dir, svc) = service();
    let base = base();
    three_examples(&svc, base);
    assert!(evaluate(
        &svc,
        SLUG,
        &cfg(Autonomy::Auto),
        "acme",
        base + 6 * DAY
    ));
    let row = svc.store().workflow_responsibilities(SLUG).pop().unwrap();
    let stale = answer(
        &svc,
        SLUG,
        &row.id,
        ResponsibilityAction::Adopt,
        Some(row.revision + 1),
        base + 7 * DAY,
    );
    assert_eq!(stale.unwrap_err(), wf::STALE);
    assert_eq!(
        svc.store().workflow_responsibilities(SLUG)[0].status,
        Status::Offered
    );

    let view = answer(
        &svc,
        SLUG,
        &row.id,
        ResponsibilityAction::Adopt,
        Some(row.revision),
        base + 7 * DAY,
    )
    .unwrap();
    assert_eq!(view.status, "active");
    assert_eq!(view.active_since_ms, Some(base + 7 * DAY));
    assert_eq!(view.examples.len(), 3);
    assert!(view.examples.iter().all(|e| {
        e.disposition == "adopted" && e.request.as_ref().is_some_and(|r| r.kind == "click")
    }));
    assert!(view.actions.contains(&"stop") && view.actions.contains(&"undo"));
    let receipt = svc.thread(SLUG, 1).pop().unwrap();
    assert_eq!(receipt.role, ThreadRole::Event);
    assert!(
        receipt
            .text
            .starts_with("From now on I investigate new failures of `ci` on `main` on my own"),
        "{}",
        receipt.text
    );
    let subject = format!("workflow:{}", row.id);
    let clicks = svc
        .store()
        .episodes_since(SLUG, 0, &[EpisodeKind::Click], 100);
    assert!(clicks.iter().any(|e| {
        e.actor == Actor::Developer
            && e.subject.as_deref() == Some(subject.as_str())
            && e.verdict.as_deref() == Some("adopt")
    }));
    // The failures it learned from stay the owner's.
    assert!(candidates(svc.store(), SLUG, base + 7 * DAY, 0).is_empty());

    // Undo takes the answer back.
    let undone = answer(
        &svc,
        SLUG,
        &row.id,
        ResponsibilityAction::Undo,
        Some(view.revision),
        base + 7 * DAY + MINUTE,
    )
    .unwrap();
    assert_eq!(undone.status, "offered");
    assert_eq!(undone.active_since_ms, None);
}

#[test]
fn declining_and_reopening_asks_again_in_a_message_of_its_own() {
    let (_dir, svc) = service();
    let base = base();
    three_examples(&svc, base);
    assert!(evaluate(
        &svc,
        SLUG,
        &cfg(Autonomy::Auto),
        "acme",
        base + 6 * DAY
    ));
    let row = svc.store().workflow_responsibilities(SLUG).pop().unwrap();
    let first = row.message_seq.expect("asked");
    let declined = answer(
        &svc,
        SLUG,
        &row.id,
        ResponsibilityAction::Decline,
        Some(row.revision),
        base + 7 * DAY,
    )
    .unwrap();
    assert_eq!(declined.status, "declined");
    assert_eq!(declined.actions, vec!["reopen", "undo", "forget"]);
    // Declined: nothing is asked on later beats.
    assert!(!evaluate(
        &svc,
        SLUG,
        &cfg(Autonomy::Auto),
        "acme",
        base + 8 * DAY
    ));

    let reopened = answer(
        &svc,
        SLUG,
        &row.id,
        ResponsibilityAction::Reopen,
        Some(declined.revision),
        base + 9 * DAY,
    )
    .unwrap();
    assert_eq!(reopened.status, "offered");
    let again = reopened.message_seq.expect("asked again");
    assert_ne!(again, first);
    assert_eq!(
        svc.thread_message(SLUG, again).map(|m| m.text),
        Some(reopened.question.clone())
    );
}

// ---- the next failure ------------------------------------------------------

#[test]
fn the_next_failure_is_investigated_once_and_stays_open_until_ci_passes() {
    let (_dir, svc) = service();
    let base = base();
    let rid = adopted(&svc, base);
    let config = cfg(Autonomy::Auto);
    let at = base + 8 * DAY;
    let incident = fail(&svc, 104, at);

    let due = candidates(svc.store(), SLUG, at, 0);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].duty_id, incident);
    assert!(owns(svc.store(), SLUG, &incident));
    // A check reserves nothing.
    let ledger = svc.ledger(SLUG);
    assert_eq!(
        dispatch(&svc, SLUG, &incident, &gate(&config, &ledger, at), false),
        Prepared::Due
    );
    assert!(runs(&svc).is_empty());

    let Prepared::Launch {
        item_id,
        responsibility_id,
        incident_id,
    } = take(&svc, &config, &incident, at + MINUTE)
    else {
        panic!("not launched");
    };
    assert_eq!(responsibility_id, rid);
    assert_eq!(incident_id, incident);
    let card = card_of(&svc, &item_id);
    assert_eq!(card.sources, vec![KEY.to_string()]);
    assert!(!card.outside_input);
    assert!(card.prompt.contains("Read only"), "{}", card.prompt);
    // A second delivery, a retry: nothing more.
    assert_eq!(
        take(&svc, &config, &incident, at + 2 * MINUTE),
        Prepared::Nothing
    );
    assert!(candidates(svc.store(), SLUG, at, 0).is_empty());
    assert!(bind(&svc, &rid, &incident, at + 2 * MINUTE));
    assert!(!bind(&svc, &rid, &incident, at + 3 * MINUTE));

    // Its decision goes on the failure; no fix starts from it.
    svc.record_decision(SLUG, &item_id, REPORT, false, at + 10 * MINUTE);
    assert!(investigation_finished(
        &svc,
        SLUG,
        &item_id,
        false,
        true,
        at + 10 * MINUTE
    ));
    let run = runs(&svc).pop().unwrap();
    assert_eq!(run.state, RunState::Finished);
    assert!(run.decision_id.is_some());
    assert!(holds_fix(svc.store(), SLUG, &item_id));
    let condition = svc
        .store()
        .duties(SLUG, DutyFilter::All)
        .into_iter()
        .find(|d| d.id == incident)
        .unwrap();
    assert!(condition.state.is_live(), "open until CI passes");
    let noted = condition.evidence.last().unwrap();
    assert!(
        noted
            .text
            .starts_with("Investigated on its own as you asked: run 104"),
        "{}",
        noted.text
    );
    // Settled once; doppel's own run is no example.
    assert!(!investigation_finished(
        &svc,
        SLUG,
        &item_id,
        false,
        true,
        at + 11 * MINUTE
    ));
    assert_eq!(svc.store().workflow_examples(SLUG).len(), 3);
}

#[test]
fn ask_leaves_one_investigate_click_and_regranting_leaves_that_failure_with_the_owner() {
    let (_dir, svc) = service();
    let base = base();
    adopted(&svc, base);
    let at = base + 8 * DAY;
    let incident = fail(&svc, 104, at);
    assert_eq!(
        take(&svc, &cfg(Autonomy::Ask), &incident, at + MINUTE),
        Prepared::Settled(RunState::HandedOff)
    );
    let run = runs(&svc).pop().unwrap();
    assert_eq!(run.state, RunState::HandedOff);
    let item_id = run.item_id.expect("its card");
    assert_eq!(
        card_of(&svc, &item_id).recommended,
        Some(EscalationMode::Research)
    );
    assert!(!holds_fix(svc.store(), SLUG, &item_id));
    // Investigations on their own again: that failure stays the owner's.
    assert_eq!(
        take(&svc, &cfg(Autonomy::Auto), &incident, at + HOUR),
        Prepared::Nothing
    );
    assert_eq!(runs(&svc).len(), 1);
}

#[test]
fn off_does_nothing_at_all() {
    let (_dir, svc) = service();
    let base = base();
    adopted(&svc, base);
    let at = base + 8 * DAY;
    let incident = fail(&svc, 104, at);
    assert_eq!(
        take(&svc, &cfg(Autonomy::Off), &incident, at + MINUTE),
        Prepared::Settled(RunState::Withheld)
    );
    assert_eq!(runs(&svc)[0].item_id, None);
    assert!(svc.ledger(SLUG).items.iter().all(|i| !i.status.is_live()));
}

#[test]
fn work_already_under_way_on_the_failure_is_followed() {
    let (_dir, svc) = service();
    let base = base();
    adopted(&svc, base);
    let at = base + 8 * DAY;
    let incident = fail(&svc, 104, at);
    // The owner had it investigated already.
    card(&svc, "mine", at + MINUTE);
    svc.record_decision(SLUG, "mine", REPORT, false, at + 2 * MINUTE);
    assert_eq!(
        take(&svc, &cfg(Autonomy::Auto), &incident, at + 3 * MINUTE),
        Prepared::Settled(RunState::Followed)
    );
    assert_eq!(runs(&svc)[0].note.as_deref(), Some(wf::INVESTIGATED));
}

#[test]
fn a_session_on_the_failure_is_followed() {
    let (_dir, svc) = service();
    let base = base();
    adopted(&svc, base);
    let at = base + 8 * DAY;
    let incident = fail(&svc, 104, at);
    card(&svc, "claimed", at + MINUTE);
    set_card(&svc, "claimed", |i| i.status = ItemStatus::Claimed);
    assert_eq!(
        take(&svc, &cfg(Autonomy::Auto), &incident, at + 2 * MINUTE),
        Prepared::Settled(RunState::Followed)
    );
    assert_eq!(runs(&svc)[0].note.as_deref(), Some(wf::SESSION));
}

#[test]
fn paused_or_over_budget_waits_and_reserves_nothing() {
    let (_dir, svc) = service();
    let base = base();
    adopted(&svc, base);
    let at = base + 8 * DAY;
    let incident = fail(&svc, 104, at);
    let paused = DoppelConfig {
        paused: true,
        ..cfg(Autonomy::Auto)
    };
    assert_eq!(
        take(&svc, &paused, &incident, at + MINUTE),
        Prepared::Wait(wf::PAUSED)
    );
    let config = cfg(Autonomy::Auto);
    let ledger = svc.ledger(SLUG);
    let poor = Gate {
        budget_ok: false,
        ..gate(&config, &ledger, at + MINUTE)
    };
    assert_eq!(
        dispatch(&svc, SLUG, &incident, &poor, true),
        Prepared::Wait(wf::BUDGET)
    );
    assert!(runs(&svc).is_empty());
    assert_eq!(candidates(svc.store(), SLUG, at + MINUTE, 0).len(), 1);
}

#[test]
fn a_recovered_incident_cannot_launch_after_preparation() {
    let (_dir, svc) = service();
    let base = base();
    let rid = adopted(&svc, base);
    let at = base + 8 * DAY;
    let incident = fail(&svc, 104, at);
    assert!(matches!(
        take(&svc, &cfg(Autonomy::Auto), &incident, at + MINUTE),
        Prepared::Launch { .. }
    ));
    recover(&svc, &incident, at + HOUR);
    assert!(!bind(&svc, &rid, &incident, at + HOUR + MINUTE));
}

#[test]
fn restart_before_or_during_research_leaves_one_click_without_an_automatic_retry() {
    for bound in [false, true] {
        let (dir, svc) = service();
        let base = base();
        let rid = adopted(&svc, base);
        let at = base + 8 * DAY;
        let config = cfg(Autonomy::Auto);
        let incident = fail(&svc, 104, at);
        let Prepared::Launch { item_id, .. } = take(&svc, &config, &incident, at + MINUTE) else {
            panic!("not reserved");
        };
        if bound {
            assert!(bind(&svc, &rid, &incident, at + 2 * MINUTE));
        }
        drop(svc);
        let svc = DoppelService::with_root(dir.path());
        recover_runs(&svc, SLUG, at + HOUR);
        recover_runs(&svc, SLUG, at + 2 * HOUR);
        let run = runs(&svc).pop().unwrap();
        assert_eq!(run.state, RunState::Skipped);
        assert_eq!(run.updated_at_ms, at + HOUR);
        assert_eq!(
            card_of(&svc, &item_id).recommended,
            Some(EscalationMode::Research)
        );
        assert_eq!(
            take(&svc, &config, &incident, at + 3 * HOUR),
            Prepared::Nothing
        );
    }
}

#[test]
fn restart_adopts_the_decision_of_a_verified_attempt_and_keeps_the_fix_on_hold() {
    use raum_core::doppel::store::delegation::{
        AttemptAction, AttemptKey, AttemptState, DecisionMode, Evidence, Repository, Reservation,
        ReserveRequest, Settlement, SourceKind,
    };
    let (_dir, svc) = service();
    let base = base();
    let rid = adopted(&svc, base);
    let at = base + 8 * DAY;
    let incident = fail(&svc, 104, at);
    let Prepared::Launch { item_id, .. } = take(&svc, &cfg(Autonomy::Auto), &incident, at + MINUTE)
    else {
        panic!("not reserved");
    };
    let store = svc.store();
    let request = ReserveRequest {
        repository: Repository {
            root: "/work/p".into(),
            remote: None,
        },
        key: AttemptKey::new(
            format!("card:{item_id}"),
            AttemptAction::Investigate,
            "run104",
        ),
        source: super::super::delegation::own_source(
            SourceKind::Responsibility,
            &format!("{rid}:{incident}"),
            false,
        ),
        explicit_retry: false,
    };
    let Reservation::New(attempt) = store
        .reserve_attempt(SLUG, &request, at + 2 * MINUTE)
        .unwrap()
    else {
        panic!("no claim");
    };
    assert!(
        store
            .workflow_bind_attempt(SLUG, &request.source.reference, attempt.id, at + 2 * MINUTE)
            .unwrap()
    );
    store
        .begin_attempt(SLUG, attempt.id, &Evidence::default(), at + 2 * MINUTE)
        .unwrap();
    svc.record_decision(SLUG, &item_id, REPORT, false, at + 3 * MINUTE);
    let verified = Settlement::new(AttemptState::Verified, DecisionMode::Automatic);
    store
        .settle_attempt(SLUG, attempt.id, &verified, at + 4 * MINUTE)
        .unwrap();
    recover_runs(&svc, SLUG, at + 2 * DAY);
    let run = runs(&svc).pop().unwrap();
    assert_eq!(run.state, RunState::Finished);
    assert!(run.decision_id.is_some());
    assert!(holds_fix(store, SLUG, &item_id));
}

#[test]
fn stopping_before_it_starts_cancels_the_reserved_run() {
    let (_dir, svc) = service();
    let base = base();
    let rid = adopted(&svc, base);
    let config = cfg(Autonomy::Auto);
    let at = base + 8 * DAY;
    let incident = fail(&svc, 104, at);
    let Prepared::Launch { .. } = take(&svc, &config, &incident, at + MINUTE) else {
        panic!("not launched");
    };
    let row = svc.store().workflow_responsibilities(SLUG).pop().unwrap();
    let stopped = answer(
        &svc,
        SLUG,
        &rid,
        ResponsibilityAction::Stop,
        Some(row.revision),
        at + 2 * MINUTE,
    )
    .unwrap();
    assert_eq!(stopped.status, "stopped");
    assert!(!bind(&svc, &rid, &incident, at + 3 * MINUTE));
    assert_eq!(runs(&svc).pop().unwrap().state, RunState::Cancelled);

    // Stopped: the next failure stays the owner's.
    recover(&svc, &incident, at + HOUR);
    let next = fail(&svc, 105, at + DAY);
    assert!(candidates(svc.store(), SLUG, at + DAY, 0).is_empty());
    assert!(!owns(svc.store(), SLUG, &next));
    assert_eq!(
        take(&svc, &config, &next, at + DAY + MINUTE),
        Prepared::Nothing
    );
}

#[test]
fn an_investigation_that_fails_is_left_to_the_owner() {
    let (_dir, svc) = service();
    let base = base();
    let rid = adopted(&svc, base);
    let config = cfg(Autonomy::Auto);
    let at = base + 8 * DAY;
    let incident = fail(&svc, 104, at);
    let Prepared::Launch { item_id, .. } = take(&svc, &config, &incident, at + MINUTE) else {
        panic!("not launched");
    };
    assert!(bind(&svc, &rid, &incident, at + MINUTE));
    assert!(investigation_finished(
        &svc,
        SLUG,
        &item_id,
        false,
        false,
        at + 5 * MINUTE
    ));
    let run = runs(&svc).pop().unwrap();
    assert_eq!(run.state, RunState::Skipped);
    assert_eq!(
        card_of(&svc, &item_id).recommended,
        Some(EscalationMode::Research)
    );
    assert!(!holds_fix(svc.store(), SLUG, &item_id));
    // Nothing is retried on its own.
    assert_eq!(take(&svc, &config, &incident, at + HOUR), Prepared::Nothing);
}

#[test]
fn a_restart_neither_forgets_the_answer_nor_runs_a_failure_twice() {
    let dir = tempfile::tempdir().unwrap();
    let base = base();
    let at = base + 8 * DAY;
    let config = cfg(Autonomy::Auto);
    let incident = {
        let svc = DoppelService::with_root(dir.path());
        adopted(&svc, base);
        let incident = fail(&svc, 104, at);
        let Prepared::Launch { .. } = take(&svc, &config, &incident, at + MINUTE) else {
            panic!("not launched");
        };
        incident
    };
    let svc = DoppelService::with_root(dir.path());
    assert_eq!(
        svc.store().workflow_responsibilities(SLUG)[0].status,
        Status::Active
    );
    assert_eq!(take(&svc, &config, &incident, at + HOUR), Prepared::Nothing);
    assert_eq!(runs(&svc).len(), 1);
}

// ---- reply detail ----------------------------------------------------------

#[test]
fn reply_detail_stays_in_its_project_unless_the_owner_shares_the_choice() {
    let (_dir, svc) = service();
    let config = cfg(Autonomy::Ask);
    let t = now_ms() - HOUR;
    for (n, text) in [(0, "Keep your replies short"), (1, "Be brief.")] {
        svc.append(
            SLUG,
            ThreadMessage {
                at_ms: t + n * MINUTE,
                role: ThreadRole::User,
                text: text.into(),
                ..ThreadMessage::default()
            },
        )
        .unwrap();
    }
    let ledger = svc.ledger(SLUG);
    let here = reply_view(svc.store(), SLUG, &config, &ledger, t + HOUR);
    assert_eq!(here.detail, Some(ReplyDetail::Concise));
    assert_eq!(here.source, Some(ReplySource::Habit));
    assert_eq!(here.learned_kind, Some(LocalKind::Habit));
    assert_eq!(here.evidence.len(), 2);
    assert_eq!(here.suggest_share, Some(ReplyDetail::Concise));
    assert_eq!(
        reply_directive(svc.store(), SLUG, &config, &ledger, t + HOUR),
        Some(ReplyDetail::Concise.directive())
    );

    // Nothing of it reaches another project.
    let elsewhere = svc.ledger(OTHER);
    let there = reply_view(svc.store(), OTHER, &config, &elsewhere, t + HOUR);
    assert_eq!(there.detail, None);
    assert!(there.evidence.is_empty());
    assert_eq!(
        reply_directive(svc.store(), OTHER, &config, &elsewhere, t + HOUR),
        None
    );

    // The owner shares the choice: only the choice travels.
    change_reply(
        &svc,
        SLUG,
        &config,
        ReplyChange::Share {
            detail: ReplyDetail::Concise,
        },
        t + HOUR,
    )
    .unwrap();
    let there = reply_view(svc.store(), OTHER, &config, &elsewhere, t + HOUR);
    assert_eq!(there.detail, Some(ReplyDetail::Concise));
    assert_eq!(there.source, Some(ReplySource::Shared));
    assert!(there.evidence.is_empty() && there.learned.is_none());
    let shown =
        serde_json::to_string(&view(svc.store(), OTHER, &config, &elsewhere, t + HOUR)).unwrap();
    assert!(
        !shown.contains("short") && !shown.contains("brief"),
        "{shown}"
    );
    assert_eq!(
        svc.store().workflow_state(OTHER).reply,
        ReplyChoice::default()
    );
    // Here the habit and the shared choice agree: nothing to suggest.
    let here = reply_view(svc.store(), SLUG, &config, &ledger, t + HOUR);
    assert_eq!(here.suggest_share, None);

    // Unshared: gone everywhere it was not learned.
    change_reply(&svc, SLUG, &config, ReplyChange::Unshare, t + HOUR).unwrap();
    assert_eq!(
        reply_view(svc.store(), OTHER, &config, &elsewhere, t + HOUR).detail,
        None
    );

    // Forgotten here: what was said before no longer counts.
    let forgot = change_reply(&svc, SLUG, &config, ReplyChange::Forget, t + HOUR).unwrap();
    assert_eq!(forgot.detail, None);
    assert!(forgot.evidence.is_empty());
    // The owner's own choice for the project wins.
    let chosen = change_reply(
        &svc,
        SLUG,
        &config,
        ReplyChange::Project {
            detail: Some(ReplyDetail::Detailed),
        },
        t + HOUR,
    )
    .unwrap();
    assert_eq!(chosen.detail, Some(ReplyDetail::Detailed));
    assert_eq!(chosen.source, Some(ReplySource::Project));
    assert_eq!(
        svc.store().workflow_state(OTHER).reply,
        ReplyChoice::default()
    );
}

#[test]
fn typed_prompts_count_only_while_sessions_are_watched() {
    let (_dir, svc) = service();
    let t = now_ms() - HOUR;
    svc.append(
        SLUG,
        ThreadMessage {
            at_ms: t,
            role: ThreadRole::User,
            text: "more detail in your reports".into(),
            ..ThreadMessage::default()
        },
    )
    .unwrap();
    svc.store()
        .append_journal(
            SLUG,
            JournalEntry {
                at_ms: t + MINUTE,
                kind: JournalKind::Prompt,
                session: "s1".into(),
                text: "keep your replies short".into(),
                author: Some(PromptAuthor::Typed),
                ..JournalEntry::default()
            },
        )
        .unwrap();
    let on = reply_requests_in(svc.store(), SLUG, true, t + HOUR);
    let off = reply_requests_in(svc.store(), SLUG, false, t + HOUR);
    assert_eq!(
        on.iter().map(|r| r.detail).collect::<Vec<_>>(),
        vec![ReplyDetail::Detailed, ReplyDetail::Concise]
    );
    assert!(matches!(on[1].cited, Cited::Prompt(_)));
    assert_eq!(off.len(), 1, "messages to doppel count either way");
    assert!(matches!(off[0].cited, Cited::Said(_)));
    assert!(reply_requests_in(svc.store(), OTHER, true, t + HOUR).is_empty());
}

#[test]
fn reply_changes_arrive_as_the_settings_send_them() {
    let share: ReplyChange =
        serde_json::from_str(r#"{"action":"share","detail":"concise"}"#).unwrap();
    assert_eq!(
        share,
        ReplyChange::Share {
            detail: ReplyDetail::Concise
        }
    );
    let clear: ReplyChange = serde_json::from_str(r#"{"action":"project","detail":null}"#).unwrap();
    assert_eq!(clear, ReplyChange::Project { detail: None });
    let forget: ReplyChange = serde_json::from_str(r#"{"action":"forget"}"#).unwrap();
    assert_eq!(forget, ReplyChange::Forget);
}
