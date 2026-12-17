use std::sync::Barrier;

use raum_core::agent::AgentState;
use raum_core::config::{Autonomy, DoppelConfig, Level, Lifecycle, WorkStage};
use raum_core::doppel::policy::{self, Action, Context, Live, Sources, Subject, Verdict};
use raum_core::doppel::store::delegation::{
    AttemptAction, AttemptKey, AttemptSource, AttemptState, ClaimRefusal, DecisionMode, Evidence,
    Grant, Observation, Overlap, Provenance, ReceiptEffect, RecoveryStep, Repository,
    ReserveRequest, SourceKind, SourceRef, SourceState, StopReason, recovery_step,
};
use raum_core::doppel::{
    DoppelItem, DoppelStore, FactState, FixPr, ItemStatus, Ledger, RunOutcome, RunRecord,
};

use super::*;

const SLUG: &str = "app";
const NOW: u64 = 1_796_000_000_000;

fn repo() -> Repository {
    Repository {
        root: "/work/app".into(),
        remote: Some("https://github.com/o/app".into()),
    }
}

fn card(id: &str, outside: bool) -> DoppelItem {
    DoppelItem {
        id: id.into(),
        title: format!("card {id}"),
        status: ItemStatus::Open,
        outside_input: outside,
        ..DoppelItem::default()
    }
}

fn ask(key: &AttemptKey, source: SourceRef) -> ReserveRequest {
    ReserveRequest {
        repository: repo(),
        key: key.clone(),
        source,
        explicit_retry: false,
    }
}

fn investigate() -> AttemptKey {
    AttemptKey::new(card_subject("ab12"), AttemptAction::Investigate, "")
}

fn mine() -> SourceRef {
    owner_source(SourceKind::Click, "card:ab12")
}

fn own() -> SourceRef {
    own_source(SourceKind::Other, "card:ab12", false)
}

fn subscriber(reference: &str, stages: &[WorkStage]) -> SourceRef {
    SourceRef {
        kind: SourceKind::Outcome,
        reference: reference.into(),
        provenance: Provenance::Automatic,
        stages: stages.to_vec(),
        ..SourceRef::default()
    }
}

fn start(store: &DoppelStore, request: &ReserveRequest) -> Claim {
    match claim(store, SLUG, request, NOW).unwrap() {
        Claimed::Start(claim) => claim,
        other => panic!("expected a new attempt, got {other:?}"),
    }
}

fn allowed(_: &AttemptSource) -> Grant {
    Grant::Allowed
}

fn gone(_: &str) -> SessionSeen {
    SessionSeen::Gone
}

/// doppel on, investigations and fixes on their own, every stage at
/// Prepare but `build`, and Plan at Tell me.
fn config(research: Autonomy, build: Level) -> DoppelConfig {
    let mut lifecycle = Lifecycle::default();
    for stage in WorkStage::ALL {
        lifecycle.set(stage, Level::Prepare);
    }
    lifecycle.set(WorkStage::Plan, Level::Tell);
    lifecycle.set(WorkStage::Build, build);
    DoppelConfig {
        enabled: true,
        research,
        fix: Autonomy::Auto,
        lifecycle: Some(lifecycle),
        ..DoppelConfig::default()
    }
}

/// The shared policy's verdicts under `cfg` and `live`.
fn by_policy<'a>(
    cfg: &'a DoppelConfig,
    sources: &'a Sources,
    live: Live,
) -> impl Fn(Action, &Subject) -> Verdict + 'a {
    move |action: Action, subject: &Subject| {
        policy::decide(action, subject, &Context { cfg, sources, live }).verdict
    }
}

fn effects(store: &DoppelStore) -> Vec<ReceiptEffect> {
    store
        .receipts_since(SLUG, 0)
        .iter()
        .map(|r| r.effect)
        .collect()
}

fn costs(store: &DoppelStore) -> Vec<u64> {
    store
        .receipts_since(SLUG, 0)
        .iter()
        .filter_map(|r| r.cost_micros)
        .collect()
}

// ---- keys and sources --------------------------------------------------------

#[test]
fn subjects_and_revisions_name_the_same_work_the_same_way() {
    assert_eq!(card_subject("ab12"), "card:ab12");
    assert_eq!(duty_subject("d1"), "duty:d1");
    let mut ledger = Ledger::default();
    for (key, digest) in [("ci:build", "d1"), ("ci:lint", "d2")] {
        ledger.facts.insert(
            key.into(),
            FactState {
                digest: digest.into(),
                ..FactState::default()
            },
        );
    }
    let item = DoppelItem {
        sources: vec!["ci:lint".into(), "ci:build".into(), "ci:gone".into()],
        ..card("ab12", false)
    };
    let revision = card_revision(&ledger, &item);
    assert_eq!(revision, "ci:build#d1,ci:gone#-,ci:lint#d2");
    // The order of its sources does not matter; a changed fact does.
    let reordered = DoppelItem {
        sources: vec!["ci:gone".into(), "ci:build".into(), "ci:lint".into()],
        ..item.clone()
    };
    assert_eq!(card_revision(&ledger, &reordered), revision);
    ledger.facts.get_mut("ci:build").unwrap().digest = "d3".into();
    assert_ne!(card_revision(&ledger, &item), revision);
    // No sources: no revision. Many: a stable hash.
    assert_eq!(card_revision(&ledger, &card("cd34", false)), "");
    let many = DoppelItem {
        sources: (0..40).map(|i| format!("watch:{i}")).collect(),
        ..card("ef56", false)
    };
    let hashed = card_revision(&ledger, &many);
    assert!(hashed.starts_with("h:") && hashed.len() == 18, "{hashed}");
    assert_eq!(card_revision(&ledger, &many), hashed);
}

#[test]
fn who_asks_for_an_investigation() {
    let ledger = Ledger {
        items: vec![card("ab12", false), card("cd34", true)],
        ..Ledger::default()
    };
    let target = research_target(&ledger, &Research::Item("ab12".into())).unwrap();
    let outside = research_target(&ledger, &Research::Item("cd34".into())).unwrap();
    assert_eq!(target.key, investigate());
    assert!(outside.outside);

    let click = research_source(&target, true, None);
    assert_eq!(click.reference, "owner:card:ab12");
    assert_eq!(click.provenance, Provenance::Owner);
    let auto = research_source(&target, false, None);
    assert_eq!(auto.reference, "auto:card:ab12");
    assert_eq!(auto.provenance, Provenance::Automatic);
    // doppel's own about a card made from outside text only follows work;
    // the owner's click on it is still theirs.
    assert_eq!(
        research_source(&outside, false, None).provenance,
        Provenance::Outside
    );
    assert_eq!(
        research_source(&outside, true, None).provenance,
        Provenance::Owner
    );
    // A subscriber keeps its reference and stages, and cannot pass for the
    // owner.
    let step = SourceRef {
        provenance: Provenance::Owner,
        ..subscriber("outcome:7#ci", &[WorkStage::Test])
    };
    let given = research_source(&target, false, Some(step));
    assert_eq!(given.reference, "outcome:7#ci");
    assert_eq!(given.provenance, Provenance::Automatic);
    assert_eq!(given.stages, vec![WorkStage::Test]);

    // A closed card has nothing to investigate; an exploration is its duty's.
    let mut closed = ledger.clone();
    closed.items[0].status = ItemStatus::Dismissed;
    assert!(research_target(&closed, &Research::Item("ab12".into())).is_none());
    assert_eq!(
        research_target(&ledger, &Research::Explore("d9".into()))
            .unwrap()
            .key,
        AttemptKey::new("duty:d9", AttemptAction::Explore, "")
    );
}

#[test]
fn each_source_is_granted_on_its_own_terms() {
    let sources = Sources::default();
    let base = Subject::stage(WorkStage::Build);
    let check = |cfg: &DoppelConfig, live: Live, source: &SourceRef| {
        let row = AttemptSource {
            source: source.clone(),
            state: SourceState::Active,
            ..AttemptSource::default()
        };
        policy_grant(by_policy(cfg, &sources, live), Action::Investigate, &base)(&row)
    };
    let on = config(Autonomy::Auto, Level::Prepare);
    let calm = Live::default();
    assert_eq!(check(&on, calm, &mine()), Grant::Allowed);
    assert_eq!(check(&on, calm, &own()), Grant::Allowed);
    // The stage a request came from limits it too: Plan is "tell me".
    assert_eq!(
        check(&on, calm, &subscriber("outcome:1#plan", &[WorkStage::Plan])),
        Grant::NeedsOwner
    );
    assert_eq!(
        check(&on, calm, &subscriber("outcome:2#ci", &[WorkStage::Test])),
        Grant::Allowed
    );
    // Outside text carries nothing.
    let foreign = own_source(SourceKind::Other, "card:ab12", true);
    assert_eq!(check(&on, calm, &foreign), Grant::Blocked);
    // Only on a click: doppel's own waits for the owner.
    let ask_first = config(Autonomy::Ask, Level::Prepare);
    assert_eq!(check(&ask_first, calm, &own()), Grant::NeedsOwner);
    assert_eq!(check(&ask_first, calm, &mine()), Grant::Allowed);
    // Switched off: not even a click.
    let off = config(Autonomy::Off, Level::Prepare);
    assert_eq!(check(&off, calm, &mine()), Grant::Blocked);
    assert_eq!(check(&off, calm, &own()), Grant::Blocked);
    // The budget spent, or the project paused: doppel's own waits, the
    // owner's click does not.
    for live in [
        Live {
            budget_spent: true,
            ..Live::default()
        },
        Live {
            ledger_paused: true,
            ..Live::default()
        },
    ] {
        assert_eq!(check(&on, live, &own()), Grant::Blocked, "{live:?}");
        assert_eq!(check(&on, live, &mine()), Grant::Allowed, "{live:?}");
    }
}

#[test]
fn who_else_is_on_a_card() {
    let seen = |id: &str| match id {
        "s-work" => SessionSeen::State(AgentState::Working),
        "s-wait" => SessionSeen::State(AgentState::Waiting),
        "s-idle" => SessionSeen::State(AgentState::Idle),
        "s-dark" => SessionSeen::Unknown,
        _ => SessionSeen::Gone,
    };
    let claimed = |session: &str| DoppelItem {
        claimed_by: Some(session.into()),
        ..card("ab12", false)
    };
    assert_eq!(card_overlap(&card("ab12", false), seen), Overlap::Clear);
    for busy in ["s-work", "s-wait"] {
        assert!(
            matches!(card_overlap(&claimed(busy), seen), Overlap::Covered(_)),
            "{busy}"
        );
    }
    assert!(matches!(
        card_overlap(&claimed("s-dark"), seen),
        Overlap::Ambiguous(_)
    ));
    assert_eq!(card_overlap(&claimed("s-idle"), seen), Overlap::Clear);
    assert_eq!(card_overlap(&claimed("s-closed"), seen), Overlap::Clear);
    let taken = DoppelItem {
        fix_taken_over: true,
        ..card("ab12", false)
    };
    assert_eq!(
        card_overlap(&taken, seen),
        Overlap::Covered("you".to_string())
    );
}

// ---- claims ----------------------------------------------------------------------

#[test]
fn a_look_a_click_and_two_subscribers_make_one_paid_start() {
    let dir = tempfile::tempdir().unwrap();
    // Two handles with a connection each.
    let first = DoppelStore::new(dir.path());
    let second = DoppelStore::new(dir.path());
    assert!(first.active_attempts(SLUG).is_empty());
    assert!(second.active_attempts(SLUG).is_empty());
    let key = investigate();
    let requests = [
        ask(&key, own_source(SourceKind::Look, "card:ab12", false)),
        ask(&key, mine()),
        ask(&key, subscriber("outcome:1#ci", &[WorkStage::Test])),
        ask(&key, subscriber("outcome:2#ci", &[WorkStage::Test])),
    ];
    let stores = [first.clone(), first.clone(), second.clone(), second];
    let barrier = Barrier::new(stores.len());
    let claimed: Vec<Claimed> = std::thread::scope(|s| {
        let handles: Vec<_> = stores
            .iter()
            .zip(&requests)
            .map(|(store, request)| {
                let barrier = &barrier;
                s.spawn(move || {
                    barrier.wait();
                    claim(store, SLUG, request, NOW).unwrap()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut started = Vec::new();
    let mut joined = 0;
    for c in claimed {
        match c {
            Claimed::Start(claim) => started.push(claim),
            Claimed::Joined(attempt) => {
                assert_eq!(attempt.state, AttemptState::Reserved);
                joined += 1;
            }
            Claimed::Refused(why) => panic!("refused: {why:?}"),
        }
    }
    assert_eq!((started.len(), joined), (1, 3));
    let mut one = started.pop().unwrap();
    let id = one.attempt().id;
    assert_eq!(first.attempt_sources(SLUG, id).len(), 4);
    // The click is among them: it launches as the owner's.
    let mode = one
        .launch(
            &repo(),
            &Overlap::Clear,
            allowed,
            &Evidence::default(),
            NOW + 1,
        )
        .unwrap();
    assert_eq!(mode, DecisionMode::Owner);
    let settled = one
        .settle(AttemptState::Verified, "done", Some(40_000), NOW + 2)
        .unwrap();
    assert_eq!(settled.cost_micros, Some(40_000));
    assert_eq!(
        effects(&first),
        vec![ReceiptEffect::Launched, ReceiptEffect::Verified]
    );
    assert_eq!(costs(&first), vec![40_000]);
}

#[test]
fn an_abandoned_claim_never_stays_reserved() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let at = |target: &str| AttemptKey::new("card:ab12", AttemptAction::Investigate, target);

    // Dropped before it launched: cancelled, nothing paid.
    let first = start(&store, &ask(&at("r1"), own()));
    let id = first.attempt().id;
    drop(first);
    assert_eq!(
        store.attempt(SLUG, id).unwrap().state,
        AttemptState::Cancelled
    );

    // Launched inside raum, then dropped (its task ended): its result
    // cannot arrive.
    let mut second = start(&store, &ask(&at("r2"), own()));
    second
        .launch(&repo(), &Overlap::Clear, allowed, &Evidence::default(), NOW)
        .unwrap();
    let id = second.attempt().id;
    drop(second);
    let cut = store.attempt(SLUG, id).unwrap();
    assert_eq!(cut.state, AttemptState::Failed);
    assert_eq!(cut.note.as_deref(), Some(CUT_OFF));

    // Launched outside raum, then dropped: nobody knows whether it went
    // through.
    let push = AttemptKey::new("card:ab12", AttemptAction::Push, "c0ffee");
    let mut third = start(&store, &ask(&push, mine()));
    third
        .launch(&repo(), &Overlap::Clear, allowed, &Evidence::default(), NOW)
        .unwrap();
    let id = third.attempt().id;
    drop(third);
    let unknown = store.attempt(SLUG, id).unwrap();
    assert_eq!(unknown.state, AttemptState::Uncertain);
    assert_eq!(unknown.note.as_deref(), Some(INTERRUPTED));

    // Settled, it stays as settled.
    let mut fourth = start(&store, &ask(&at("r3"), own()));
    fourth
        .launch(&repo(), &Overlap::Clear, allowed, &Evidence::default(), NOW)
        .unwrap();
    let id = fourth.attempt().id;
    assert!(
        fourth
            .settle(AttemptState::Verified, "done", Some(5), NOW + 1)
            .is_some()
    );
    assert_eq!(
        store.attempt(SLUG, id).unwrap().state,
        AttemptState::Verified
    );
    assert_eq!(costs(&store), vec![5]);
}

// ---- the check right before launch ---------------------------------------------

#[test]
fn an_agent_already_on_the_card_is_followed() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let seen = |_: &str| SessionSeen::State(AgentState::Working);
    let busy = DoppelItem {
        claimed_by: Some("s1".into()),
        ..card("ab12", false)
    };
    let overlap = card_overlap(&busy, seen);

    let mut auto = start(&store, &ask(&investigate(), own()));
    let why = auto
        .launch(&repo(), &overlap, allowed, &Evidence::default(), NOW)
        .unwrap_err();
    assert!(matches!(why, StopReason::Covered(_)), "{why:?}");
    assert_eq!(stop_skip(&why), RunSkip::SessionWorking);
    let id = auto.attempt().id;
    auto.give_up(&why, NOW);
    assert_eq!(
        store.attempt(SLUG, id).unwrap().state,
        AttemptState::Cancelled
    );
    // The owner's own click goes ahead.
    let mut click = start(
        &store,
        &ReserveRequest {
            explicit_retry: true,
            ..ask(&investigate(), mine())
        },
    );
    assert_eq!(
        click.launch(&repo(), &overlap, allowed, &Evidence::default(), NOW),
        Ok(DecisionMode::Owner)
    );
    assert_eq!(
        effects(&store)
            .iter()
            .filter(|e| **e == ReceiptEffect::Launched)
            .count(),
        1
    );
}

#[test]
fn ambiguous_overlap_waits_until_it_is_clear() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let dark = DoppelItem {
        claimed_by: Some("s1".into()),
        ..card("ab12", false)
    };
    let overlap = card_overlap(&dark, |_: &str| SessionSeen::Unknown);
    let mut auto = start(&store, &ask(&investigate(), own()));
    let why = auto
        .launch(&repo(), &overlap, allowed, &Evidence::default(), NOW)
        .unwrap_err();
    assert!(why.waits(), "{why:?}");
    auto.give_up(&why, NOW);
    // Clear on the next try: it starts then, on its own terms.
    let mut again = start(&store, &ask(&investigate(), own()));
    assert_eq!(again.attempt().generation, 2);
    assert_eq!(
        again.launch(
            &repo(),
            &Overlap::Clear,
            allowed,
            &Evidence::default(),
            NOW + 1
        ),
        Ok(DecisionMode::Automatic)
    );
}

#[test]
fn a_silent_takeover_holds_the_card_for_the_owner() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let item = card("ab12", false);
    let ledger = Ledger {
        items: vec![item.clone()],
        ..Ledger::default()
    };
    let mut fix = start(&store, &fix_request(repo(), &ledger, &item, false));
    fix.launch(&repo(), &Overlap::Clear, allowed, &Evidence::default(), NOW)
        .unwrap();
    let running = fix.attempt().clone();
    // raum stopped; meanwhile the owner typed into the fix's session.
    std::mem::forget(fix);
    let taken = Ledger {
        items: vec![DoppelItem {
            fix_taken_over: true,
            ..item.clone()
        }],
        ..Ledger::default()
    };
    let seen = observe(&taken, &running, gone);
    assert_eq!(seen, Observation::TakenOver("you".into()));
    let step = recovery_step(&running, Some(&repo()), &seen);
    assert!(matches!(step, RecoveryStep::Release { .. }));
    store
        .recover_attempt(SLUG, &running, &step, NOW + 1)
        .unwrap();
    // doppel does not start it again on its own, however it is allowed…
    let refused = claim(
        &store,
        SLUG,
        &fix_request(repo(), &ledger, &item, false),
        NOW + 2,
    )
    .unwrap();
    assert!(matches!(
        refused,
        Claimed::Refused(ClaimRefusal::HeldByOwner)
    ));
    assert_eq!(refusal_skip(ClaimRefusal::HeldByOwner), RunSkip::Disabled);
    // …until the owner hands it back.
    assert_eq!(
        hand_back_card(&store, SLUG, "ab12", &[AttemptAction::Fix]),
        1
    );
    start(&store, &fix_request(repo(), &ledger, &item, false));
}

#[test]
fn a_source_from_outside_text_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let ledger = Ledger {
        items: vec![card("cd34", true)],
        ..Ledger::default()
    };
    let target = research_target(&ledger, &Research::Item("cd34".into())).unwrap();
    let request = ask(&target.key, research_source(&target, false, None));
    let refused = claim(&store, SLUG, &request, NOW).unwrap();
    assert!(matches!(
        refused,
        Claimed::Refused(ClaimRefusal::OutsideSource)
    ));
    assert_eq!(refusal_skip(ClaimRefusal::OutsideSource), RunSkip::Disabled);
    assert!(store.active_attempts(SLUG).is_empty());
}

#[test]
fn a_spent_budget_holds_doppels_own_and_not_the_click() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let sources = Sources::default();
    let cfg = config(Autonomy::Auto, Level::Prepare);
    let spent = Live {
        budget_spent: true,
        ..Live::default()
    };
    let base = Subject::stage(WorkStage::Build);

    let mut auto = start(&store, &ask(&investigate(), own()));
    let check = policy_grant(by_policy(&cfg, &sources, spent), Action::Investigate, &base);
    let why = auto
        .launch(&repo(), &Overlap::Clear, check, &Evidence::default(), NOW)
        .unwrap_err();
    assert_eq!(why, StopReason::NotAllowed);
    assert_eq!(stop_skip(&why), RunSkip::Disabled);
    auto.give_up(&why, NOW);

    let mut click = start(
        &store,
        &ReserveRequest {
            explicit_retry: true,
            ..ask(&investigate(), mine())
        },
    );
    let check = policy_grant(by_policy(&cfg, &sources, spent), Action::Investigate, &base);
    assert_eq!(
        click.launch(&repo(), &Overlap::Clear, check, &Evidence::default(), NOW),
        Ok(DecisionMode::Owner)
    );
}

#[test]
fn a_stage_change_between_selection_and_launch_is_seen() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let sources = Sources::default();
    let base = Subject::stage(WorkStage::Build);
    // Selected while Build was "prepare"; set to "tell me" before it starts.
    let before = config(Autonomy::Auto, Level::Prepare);
    let after = config(Autonomy::Auto, Level::Tell);
    let mut auto = start(&store, &ask(&investigate(), own()));
    assert_eq!(
        grant(
            &store.attempt_sources(SLUG, auto.attempt().id)[0],
            &base,
            &|s: &Subject| by_policy(&before, &sources, Live::default())(Action::Investigate, s)
        ),
        Grant::Allowed
    );
    let check = policy_grant(
        by_policy(&after, &sources, Live::default()),
        Action::Investigate,
        &base,
    );
    let why = auto
        .launch(&repo(), &Overlap::Clear, check, &Evidence::default(), NOW)
        .unwrap_err();
    assert_eq!(why, StopReason::NeedsOwner);
    auto.give_up(&why, NOW);
    assert!(
        effects(&store)
            .iter()
            .all(|e| *e != ReceiptEffect::Launched)
    );
}

// ---- sources stop asking; the owner decides ---------------------------------------

#[test]
fn withdrawing_one_subscriber_keeps_what_another_may_do() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let sources = Sources::default();
    let cfg = config(Autonomy::Auto, Level::Prepare);
    let base = Subject::stage(WorkStage::Build);

    // Two subscribers, each allowed on its own.
    let key = investigate();
    let mut shared = start(
        &store,
        &ask(&key, subscriber("outcome:1#ci", &[WorkStage::Test])),
    );
    claim(
        &store,
        SLUG,
        &ask(&key, subscriber("outcome:2#ci", &[WorkStage::Maintain])),
        NOW,
    )
    .unwrap();
    let cancelled = withdraw(&store, SLUG, "outcome:1#ci");
    assert_eq!(cancelled.len(), 1);
    assert!(cancelled[0].carried);
    let check = policy_grant(
        by_policy(&cfg, &sources, Live::default()),
        Action::Investigate,
        &base,
    );
    assert_eq!(
        shared.launch(&repo(), &Overlap::Clear, check, &Evidence::default(), NOW),
        Ok(DecisionMode::Automatic)
    );

    // The one left is not allowed on its own: the withdrawn one's permission
    // does not linger.
    let other = AttemptKey::new("card:ab12", AttemptAction::Investigate, "r2");
    let mut held = start(
        &store,
        &ask(&other, subscriber("outcome:3#ci", &[WorkStage::Test])),
    );
    claim(
        &store,
        SLUG,
        &ask(&other, subscriber("outcome:4#plan", &[WorkStage::Plan])),
        NOW,
    )
    .unwrap();
    withdraw(&store, SLUG, "outcome:3#ci");
    let check = policy_grant(
        by_policy(&cfg, &sources, Live::default()),
        Action::Investigate,
        &base,
    );
    assert_eq!(
        held.launch(&repo(), &Overlap::Clear, check, &Evidence::default(), NOW),
        Err(StopReason::NeedsOwner)
    );
}

#[test]
fn a_regrant_alone_resumes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let sources = Sources::default();
    let cfg = config(Autonomy::Auto, Level::Handle);
    let item = card("ab12", false);
    let ledger = Ledger {
        items: vec![item.clone()],
        ..Ledger::default()
    };

    // Declined: the fix is allowed again in the settings, and still waits for
    // the owner's hand-back.
    assert!(hold_card(
        &store,
        SLUG,
        &repo(),
        "ab12",
        &[AttemptAction::Fix],
        "you declined it"
    ));
    assert!(matches!(
        claim(
            &store,
            SLUG,
            &fix_request(repo(), &ledger, &item, false),
            NOW
        )
        .unwrap(),
        Claimed::Refused(ClaimRefusal::HeldByOwner)
    ));
    hand_back_card(&store, SLUG, "ab12", &[AttemptAction::Fix]);
    let base = super::super::policy::subject_for(Action::Fix, &item);
    let mut fix = start(&store, &fix_request(repo(), &ledger, &item, false));
    // An agent that can run a fix without pushing is installed.
    let isolated = Live {
        isolated_worker: true,
        ..Live::default()
    };
    let check = policy_grant(by_policy(&cfg, &sources, isolated), Action::Fix, &base);
    assert_eq!(
        fix.launch(&repo(), &Overlap::Clear, check, &Evidence::default(), NOW),
        Ok(DecisionMode::Automatic)
    );

    // Paused before it started: given up, and unpausing does not start that
    // reservation again; a new request goes through every check.
    let base = Subject::stage(WorkStage::Build);
    let paused = Live {
        ledger_paused: true,
        ..Live::default()
    };
    let mut auto = start(&store, &ask(&investigate(), own()));
    let old = auto.attempt().id;
    let check = policy_grant(
        by_policy(&cfg, &sources, paused),
        Action::Investigate,
        &base,
    );
    let why = auto
        .launch(&repo(), &Overlap::Clear, check, &Evidence::default(), NOW)
        .unwrap_err();
    auto.give_up(&why, NOW);
    assert!(matches!(
        store
            .begin_attempt(SLUG, old, &Evidence::default(), NOW + 1)
            .unwrap(),
        raum_core::doppel::store::delegation::Launch::Refused(_)
    ));
    let mut fresh = start(&store, &ask(&investigate(), own()));
    assert_ne!(fresh.attempt().id, old);
    let check = policy_grant(
        by_policy(&cfg, &sources, Live::default()),
        Action::Investigate,
        &base,
    );
    assert!(
        fresh
            .launch(
                &repo(),
                &Overlap::Clear,
                check,
                &Evidence::default(),
                NOW + 1
            )
            .is_ok()
    );

    // The project now points at another repository: its work there is
    // history, a reservation from before cannot launch, and the same
    // request is new work.
    let moved = Repository {
        root: "/work/fork".into(),
        remote: None,
    };
    let push = AttemptKey::new("card:ab12", AttemptAction::Push, "c0ffee");
    let mut before = start(&store, &ask(&push, mine()));
    assert_eq!(
        before.launch(&moved, &Overlap::Clear, allowed, &Evidence::default(), NOW),
        Err(StopReason::OtherRepository)
    );
    before
        .launch(&repo(), &Overlap::Clear, allowed, &Evidence::default(), NOW)
        .unwrap();
    let running = before.attempt().clone();
    std::mem::forget(before);
    let step = recovery_step(&running, Some(&moved), &Observation::Unknown);
    let settled = store
        .recover_attempt(SLUG, &running, &step, NOW + 2)
        .unwrap()
        .unwrap();
    assert_eq!(settled.state, AttemptState::Cancelled);
    let elsewhere = ReserveRequest {
        repository: moved.clone(),
        ..ask(&push, mine())
    };
    let mut fork = start(&store, &elsewhere);
    assert_eq!(fork.attempt().repository, moved);
    assert!(
        fork.launch(
            &moved,
            &Overlap::Clear,
            allowed,
            &Evidence::default(),
            NOW + 3
        )
        .is_ok()
    );
}

// ---- recovery ----------------------------------------------------------------------

fn attempt(action: AttemptAction, evidence: Evidence) -> Attempt {
    Attempt {
        id: 1,
        project: SLUG.into(),
        repository: repo(),
        subject: "card:ab12".into(),
        action,
        generation: 1,
        state: AttemptState::Running,
        evidence,
        created_at_ms: NOW,
        updated_at_ms: NOW,
        launched_at_ms: Some(NOW),
        ..Attempt::default()
    }
}

#[test]
fn recovery_sees_results_only_by_their_exact_identity() {
    // A run inside raum, by its run id.
    let ledger = Ledger {
        runs: vec![
            RunRecord {
                id: "r1".into(),
                cost_usd: Some(0.25),
                outcome: RunOutcome::Changed,
                ..RunRecord::default()
            },
            RunRecord {
                id: "r2".into(),
                outcome: RunOutcome::Failed,
                ..RunRecord::default()
            },
        ],
        ..Ledger::default()
    };
    let run = |id: Option<&str>| {
        attempt(
            AttemptAction::Investigate,
            Evidence {
                run: id.map(str::to_string),
                ..Evidence::default()
            },
        )
    };
    assert_eq!(
        observe(&ledger, &run(Some("r1")), gone),
        Observation::Succeeded {
            cost_micros: Some(250_000)
        }
    );
    assert!(matches!(
        observe(&ledger, &run(Some("r2")), gone),
        Observation::Failed(_)
    ));
    for missing in [Some("r9"), None] {
        assert_eq!(
            observe(&ledger, &run(missing), gone),
            Observation::Failed(CUT_OFF.into())
        );
    }

    // A fix: its session on the card since the launch, or its own session.
    let fix = attempt(AttemptAction::Fix, Evidence::default());
    let with = |item: DoppelItem| Ledger {
        items: vec![item],
        ..Ledger::default()
    };
    let started = DoppelItem {
        fix_session: Some("s1".into()),
        dispatched_at_ms: NOW + 5,
        ..card("ab12", false)
    };
    assert_eq!(
        observe(&with(started.clone()), &fix, gone),
        Observation::Succeeded { cost_micros: None }
    );
    let older = DoppelItem {
        dispatched_at_ms: NOW - 5,
        ..started
    };
    assert_eq!(
        observe(&with(older.clone()), &fix, gone),
        Observation::Unknown
    );
    let own_session = attempt(
        AttemptAction::Fix,
        Evidence {
            session: Some("s2".into()),
            ..Evidence::default()
        },
    );
    assert_eq!(
        observe(&with(older), &own_session, |_: &str| {
            SessionSeen::State(AgentState::Idle)
        }),
        Observation::Succeeded { cost_micros: None }
    );
    let elsewhere = DoppelItem {
        claimed_by: Some("s3".into()),
        ..card("ab12", false)
    };
    assert_eq!(
        observe(&with(elsewhere), &fix, |_: &str| {
            SessionSeen::State(AgentState::Working)
        }),
        Observation::TakenOver("the session s3".into())
    );

    // A push, by its commit.
    let push = attempt(
        AttemptAction::Push,
        Evidence {
            commit: Some("c0ffee".into()),
            ..Evidence::default()
        },
    );
    let pushed = |commit: Option<&str>| {
        with(DoppelItem {
            fix_pushed: commit.map(str::to_string),
            ..card("ab12", false)
        })
    };
    assert_eq!(
        observe(&pushed(Some("c0ffee")), &push, gone),
        Observation::Succeeded { cost_micros: None }
    );
    for other in [Some("beef"), None] {
        assert_eq!(observe(&pushed(other), &push, gone), Observation::Unknown);
    }

    // A merge, by its pull request.
    let merge = attempt(
        AttemptAction::Merge,
        Evidence {
            pr: Some(7),
            ..Evidence::default()
        },
    );
    let pr = |number: u64, state: &str| {
        with(DoppelItem {
            pr: Some(FixPr {
                number,
                state: state.into(),
                ..FixPr::default()
            }),
            ..card("ab12", false)
        })
    };
    assert_eq!(
        observe(&pr(7, "merged"), &merge, gone),
        Observation::Succeeded { cost_micros: None }
    );
    assert!(matches!(
        observe(&pr(7, "closed"), &merge, gone),
        Observation::Failed(_)
    ));
    assert_eq!(
        observe(&pr(8, "merged"), &merge, gone),
        Observation::Unknown
    );
    assert_eq!(observe(&pr(7, "open"), &merge, gone), Observation::Unknown);
    // The card is gone: nothing tells.
    assert_eq!(
        observe(&Ledger::default(), &push, gone),
        Observation::Unknown
    );
}

#[test]
fn a_cut_off_investigation_is_started_again_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let cut_off = |store: &DoppelStore| {
        let mut run = start(
            store,
            &ReserveRequest {
                explicit_retry: true,
                ..ask(&investigate(), mine())
            },
        );
        run.launch(&repo(), &Overlap::Clear, allowed, &Evidence::default(), NOW)
            .unwrap();
        // The quit ends its task.
        drop(run);
    };
    assert!(may_rerun_cut_off(&store, SLUG, "ab12"));
    cut_off(&store);
    assert!(
        may_rerun_cut_off(&store, SLUG, "ab12"),
        "started again once"
    );
    cut_off(&store);
    assert!(!may_rerun_cut_off(&store, SLUG, "ab12"), "cut off again");
    // One that came back resets it.
    let mut done = start(
        &store,
        &ReserveRequest {
            explicit_retry: true,
            ..ask(&investigate(), mine())
        },
    );
    done.launch(&repo(), &Overlap::Clear, allowed, &Evidence::default(), NOW)
        .unwrap();
    done.settle(
        AttemptState::Verified,
        "its report is on the card",
        None,
        NOW,
    );
    assert!(may_rerun_cut_off(&store, SLUG, "ab12"));
}
