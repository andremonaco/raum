//! A fix's durable attempt on the path that starts it (enable-proactive-
//! doppel, tasks 3.3–3.5): reserved before its worktree is made, checked
//! again with what is read right before its session launches, settled by
//! what was seen, reconciled after a quit by its exact session, held by the
//! owner's "Not now" and handed back only by their own click.

use raum_core::agent::AgentState;
use raum_core::config::{Level, Lifecycle, WorkStage};
use raum_core::doppel::FactState;
use raum_core::doppel::policy::{self, Context, Live, Sources};
use raum_core::doppel::store::delegation::{
    Launch, MAX_AUTO_FAILURES, RETRY_AFTER_FAILURE_MS, ReceiptEffect, ReserveRequest, SourceKind,
    SourceRef,
};

use super::*;
use crate::commands::doppel::delegation::{card_subject, withdraw};
use crate::commands::doppel::runtime::recover_in;

const SLUG: &str = "app";
const NOW: u64 = 1_796_000_000_000;
const ID: &str = "ab12";
const SESSION: &str = "raum-codex-9";

fn repo() -> Repository {
    Repository {
        root: "/work/app".into(),
        remote: Some("https://github.com/o/app".into()),
    }
}

/// Open card `ab12`, made from the CI fact `ci:build`.
fn card() -> DoppelItem {
    DoppelItem {
        id: ID.into(),
        title: "Make the build green again".into(),
        status: ItemStatus::Open,
        sources: vec!["ci:build".into()],
        ..DoppelItem::default()
    }
}

fn fact(digest: &str) -> FactState {
    FactState {
        digest: digest.into(),
        ..FactState::default()
    }
}

/// A ledger with `item`, its fact at `digest`: another digest is new
/// evidence, and so new work.
fn book(item: DoppelItem, digest: &str) -> Ledger {
    let mut ledger = Ledger {
        items: vec![item],
        ..Ledger::default()
    };
    ledger.facts.insert("ci:build".into(), fact(digest));
    ledger
}

/// doppel on, fixes on their own, every stage at `level`.
fn config(level: Level) -> DoppelConfig {
    let mut lifecycle = Lifecycle::default();
    for stage in WorkStage::ALL {
        lifecycle.set(stage, level);
    }
    DoppelConfig {
        enabled: true,
        fix: Autonomy::Auto,
        lifecycle: Some(lifecycle),
        ..DoppelConfig::default()
    }
}

fn branch() -> Evidence {
    Evidence {
        branch: Some("doppel/make-the-build-green-again-0001-ab12".into()),
        ..Evidence::default()
    }
}

fn session(id: &str) -> Evidence {
    Evidence {
        session: Some(id.into()),
        ..Evidence::default()
    }
}

fn started_fix(session: &str) -> StartedFix {
    StartedFix {
        started: DoppelFixStarted {
            session_id: session.into(),
            worktree_path: "/work/app-fix".into(),
            branch: "doppel/make-the-build-green-again-0001-ab12".into(),
        },
        harness: AgentKind::Codex,
        destination: None,
    }
}

fn reserve(
    store: &DoppelStore,
    ledger: &Ledger,
    origin: FixOrigin,
    now_ms: u64,
) -> Result<Claim, String> {
    reserve_fix(store, SLUG, ledger, ID, &repo(), origin, now_ms)
}

/// The one paid start of each attempt so far.
fn launched(store: &DoppelStore) -> usize {
    store
        .receipts_since(SLUG, 0)
        .iter()
        .filter(|r| r.effect == ReceiptEffect::Launched)
        .count()
}

fn state(store: &DoppelStore, id: i64) -> AttemptState {
    store.attempt(SLUG, id).unwrap().state
}

/// raum starts again at `started_ms` and reconciles what was active, by
/// what `ledger` and the sessions (`seen`) show. Each attempt's state after.
fn restart(
    store: &DoppelStore,
    ledger: &Ledger,
    seen: SessionSeen,
    started_ms: u64,
) -> Vec<AttemptState> {
    recover_in(
        store,
        started_ms,
        |_| Some(repo()),
        |_| ledger.clone(),
        |_| seen,
    )
    .into_iter()
    .map(|r| r.after.state)
    .collect()
}

/// What is read right before the launch: the card, the repository, the
/// settings, what is live, what an agent session shows and whether a
/// responsibility's investigation ran on the card.
struct AtLaunch {
    ledger: Ledger,
    repository: Repository,
    cfg: DoppelConfig,
    live: Live,
    seen: SessionSeen,
    learned: bool,
}

impl AtLaunch {
    /// As at the reservation: fixes on their own everywhere, an agent that
    /// cannot push installed, nobody else on the card.
    fn new(ledger: Ledger) -> Self {
        Self {
            ledger,
            repository: repo(),
            cfg: config(Level::Handle),
            live: Live {
                isolated_worker: true,
                ..Live::default()
            },
            seen: SessionSeen::Gone,
            learned: false,
        }
    }

    fn launch(&self, attempt: &mut Claim, now_ms: u64) -> Result<DecisionMode, StopReason> {
        let sources = Sources::default();
        let (cfg, live) = (&self.cfg, self.live);
        let decide = |action: Action, subject: &Subject| {
            let context = Context {
                cfg,
                sources: &sources,
                live,
            };
            policy::decide(action, subject, &context).verdict
        };
        let seen = |_: &str| self.seen;
        let check = LaunchCheck {
            ledger: &self.ledger,
            repository: &self.repository,
            seen: &seen,
            decide: &decide,
            learned: self.learned,
        };
        launch_fix(attempt, ID, &check, &branch(), now_ms)
    }
}

/// `start_fix` as written.
fn start_fix_source() -> &'static str {
    let source = include_str!("dispatch.rs");
    let from = source.find("async fn start_fix<").unwrap();
    let to = from + source[from..].find("\n}\n").unwrap();
    &source[from..to]
}

// ---- one fix per card and evidence ---------------------------------------------

#[test]
fn one_fix_per_card_and_evidence_whoever_asks() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let ledger = book(card(), "d1");

    let mut first = reserve(&store, &ledger, FixOrigin::Auto, NOW).unwrap();
    // A second escalation while it is starting starts nothing.
    assert_eq!(
        reserve(&store, &ledger, FixOrigin::Auto, NOW).unwrap_err(),
        "a fix for this is already starting"
    );
    let at = AtLaunch::new(ledger.clone());
    assert_eq!(at.launch(&mut first, NOW + 1), Ok(DecisionMode::Automatic));
    // Nor does the owner's click while it runs.
    assert_eq!(
        reserve(&store, &ledger, FixOrigin::User, NOW + 1).unwrap_err(),
        "a fix for this is already starting"
    );
    let id = first.attempt().id;
    let settled = settle_started(first, true, false, NOW + 2).unwrap();
    assert_eq!(settled.state, AttemptState::Verified);
    assert_eq!(settled.evidence.branch, branch().branch);

    // The same evidence again: its result is shared, no second fix starts.
    assert_eq!(
        reserve(&store, &ledger, FixOrigin::Auto, NOW + 3).unwrap_err(),
        "a fix for the same evidence started already"
    );
    assert_eq!(launched(&store), 1);
    // New evidence is new work.
    let next = reserve(&store, &book(card(), "d2"), FixOrigin::Auto, NOW + 4).unwrap();
    assert_ne!(next.attempt().id, id);
    // The owner's click starts one of its own.
    assert!(reserve(&store, &ledger, FixOrigin::User, NOW + 5).is_ok());
    // Only an open card is fixed.
    let closed = book(
        DoppelItem {
            status: ItemStatus::Claimed,
            ..card()
        },
        "d3",
    );
    assert_eq!(
        reserve(&store, &closed, FixOrigin::User, NOW + 6).unwrap_err(),
        "item is not open"
    );
}

// ---- the check right before the launch -------------------------------------------

#[test]
fn an_agent_already_working_on_the_card_is_followed_and_the_click_goes_ahead() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let busy = DoppelItem {
        claimed_by: Some("raum-claude-3".into()),
        ..card()
    };
    let mut at = AtLaunch::new(book(busy, "d1"));
    at.seen = SessionSeen::State(AgentState::Working);

    let mut auto = reserve(&store, &at.ledger, FixOrigin::Auto, NOW).unwrap();
    let id = auto.attempt().id;
    let why = at.launch(&mut auto, NOW).unwrap_err();
    assert_eq!(why, StopReason::Covered("the session raum-claude-3".into()));
    auto.give_up(&why, NOW);
    assert_eq!(state(&store, id), AttemptState::Cancelled);
    assert_eq!(launched(&store), 0);

    let mut click = reserve(&store, &at.ledger, FixOrigin::User, NOW + 1).unwrap();
    assert_eq!(at.launch(&mut click, NOW + 1), Ok(DecisionMode::Owner));
    assert_eq!(launched(&store), 1);
}

#[test]
fn a_session_whose_state_cannot_be_read_waits_until_it_is_clear() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let dark = DoppelItem {
        claimed_by: Some("raum-claude-3".into()),
        ..card()
    };
    let mut at = AtLaunch::new(book(dark, "d1"));
    at.seen = SessionSeen::Unknown;

    let mut auto = reserve(&store, &at.ledger, FixOrigin::Auto, NOW).unwrap();
    let why = at.launch(&mut auto, NOW).unwrap_err();
    assert!(
        matches!(why, StopReason::Ambiguous(_)) && why.waits(),
        "{why:?}"
    );
    auto.give_up(&why, NOW);
    // Clear on the next try: not a failure, so a new reservation at once.
    at.seen = SessionSeen::Gone;
    let mut again = reserve(&store, &at.ledger, FixOrigin::Auto, NOW + 1).unwrap();
    assert_eq!(again.attempt().generation, 2);
    assert_eq!(at.launch(&mut again, NOW + 1), Ok(DecisionMode::Automatic));
}

#[test]
fn a_silent_takeover_is_followed_and_held_until_the_owner_starts_a_fix() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let ledger = book(card(), "d1");
    let taken = DoppelItem {
        fix_taken_over: true,
        ..card()
    };

    // Reserved; before the launch the owner typed into the card's last fix
    // session.
    let mut auto = reserve(&store, &ledger, FixOrigin::Auto, NOW).unwrap();
    let why = AtLaunch::new(book(taken.clone(), "d1"))
        .launch(&mut auto, NOW)
        .unwrap_err();
    assert_eq!(why, StopReason::Covered("you".into()));
    auto.give_up(&why, NOW);

    // A fix that ran when raum stopped, which the owner took over meanwhile:
    // the restart leaves it to them and holds the card's fix.
    let mut running = reserve(&store, &ledger, FixOrigin::Auto, NOW + 1).unwrap();
    AtLaunch::new(ledger.clone())
        .launch(&mut running, NOW + 1)
        .unwrap();
    std::mem::forget(running);
    let after = restart(&store, &book(taken, "d1"), SessionSeen::Gone, NOW + 10);
    assert_eq!(after, vec![AttemptState::Cancelled]);
    assert!(store.is_held(SLUG, &card_subject(ID), AttemptAction::Fix));
    // doppel starts none of its own, however the settings read, at new
    // evidence too…
    assert_eq!(
        reserve(&store, &book(card(), "d2"), FixOrigin::Auto, NOW + 11).unwrap_err(),
        refusal_text(ClaimRefusal::HeldByOwner)
    );
    // …until the owner's own click started one: their hand-back.
    let mut click = reserve(&store, &ledger, FixOrigin::User, NOW + 12).unwrap();
    assert_eq!(
        AtLaunch::new(ledger.clone()).launch(&mut click, NOW + 12),
        Ok(DecisionMode::Owner)
    );
    settle_started(click, true, false, NOW + 13);
    assert!(hand_back_on_click(&store, SLUG, ID) >= 1);
    assert!(!store.is_held(SLUG, &card_subject(ID), AttemptAction::Fix));
    assert!(reserve(&store, &book(card(), "d3"), FixOrigin::Auto, NOW + 14).is_ok());
}

#[test]
fn outside_text_starts_no_fix_of_doppels_own_and_is_seen_at_launch() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let outside = DoppelItem {
        outside_input: true,
        ..card()
    };
    let ledger = book(outside.clone(), "d1");
    assert_eq!(
        reserve(&store, &ledger, FixOrigin::Auto, NOW).unwrap_err(),
        refusal_text(ClaimRefusal::OutsideSource)
    );
    assert!(store.active_attempts(SLUG).is_empty());
    // The owner's click starts it.
    let mut click = reserve(&store, &ledger, FixOrigin::User, NOW).unwrap();
    assert_eq!(
        AtLaunch::new(ledger).launch(&mut click, NOW),
        Ok(DecisionMode::Owner)
    );
    settle_started(click, true, false, NOW + 1);

    // Reserved from the project's own evidence; outside text reached the
    // card before the launch: doppel's own waits for the owner.
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let mut auto = reserve(&store, &book(card(), "d1"), FixOrigin::Auto, NOW).unwrap();
    assert_eq!(
        AtLaunch::new(book(outside, "d1")).launch(&mut auto, NOW),
        Err(StopReason::NeedsOwner)
    );
    assert_eq!(launched(&store), 0);
}

#[test]
fn a_spent_budget_holds_doppels_own_fix_and_not_the_click() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let mut at = AtLaunch::new(book(card(), "d1"));
    at.live.budget_spent = true;

    let mut auto = reserve(&store, &at.ledger, FixOrigin::Auto, NOW).unwrap();
    let why = at.launch(&mut auto, NOW).unwrap_err();
    assert_eq!(why, StopReason::NotAllowed);
    auto.give_up(&why, NOW);

    let mut click = reserve(&store, &at.ledger, FixOrigin::User, NOW + 1).unwrap();
    assert_eq!(at.launch(&mut click, NOW + 1), Ok(DecisionMode::Owner));
}

#[test]
fn a_stage_change_between_selection_and_launch_is_seen() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let mut at = AtLaunch::new(book(card(), "d1"));

    // Reserved while every stage was at Handle it; set to Tell me before the
    // launch.
    let mut auto = reserve(&store, &at.ledger, FixOrigin::Auto, NOW).unwrap();
    at.cfg = config(Level::Tell);
    let why = at.launch(&mut auto, NOW).unwrap_err();
    assert_eq!(why, StopReason::NeedsOwner);
    auto.give_up(&why, NOW);

    // Fixes switched off meanwhile: not even the click launches.
    at.cfg.fix = Autonomy::Off;
    let mut click = reserve(&store, &at.ledger, FixOrigin::User, NOW + 1).unwrap();
    assert_eq!(at.launch(&mut click, NOW + 1), Err(StopReason::NotAllowed));
    assert_eq!(launched(&store), 0);
}

#[test]
fn a_learned_investigation_stops_before_any_fix_of_doppels_own() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let mut at = AtLaunch::new(book(card(), "d1"));
    at.learned = true;

    let mut auto = reserve(&store, &at.ledger, FixOrigin::Auto, NOW).unwrap();
    let why = at.launch(&mut auto, NOW).unwrap_err();
    assert_eq!(why, StopReason::NotAllowed);
    auto.give_up(&why, NOW);
    assert_eq!(launched(&store), 0);
    // The owner's click still starts one.
    let mut click = reserve(&store, &at.ledger, FixOrigin::User, NOW + 1).unwrap();
    assert_eq!(at.launch(&mut click, NOW + 1), Ok(DecisionMode::Owner));

    // `start_fix` asks `workflow::holds_fix` before anything is reserved for
    // doppel's own fix, and again with what is read right before the launch.
    let start = start_fix_source();
    let asks = "super::workflow::holds_fix(svc.store(), slug, item_id)";
    assert_eq!(start.matches(asks).count(), 2);
    let gate = start.find(asks).unwrap();
    assert!(gate < start.find("reserve_fix(").unwrap());
    assert!(start[..gate].contains("if origin == FixOrigin::Auto {"));
    assert!(start.contains("return Err(FixError::Refused(LEARNED.to_string()));"));
}

#[test]
fn a_paused_project_and_a_remapped_repository_resume_nothing_on_a_regrant_alone() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let mut at = AtLaunch::new(book(card(), "d1"));

    // Paused before it launched: given up, and unpausing does not launch
    // that reservation.
    let mut auto = reserve(&store, &at.ledger, FixOrigin::Auto, NOW).unwrap();
    let id = auto.attempt().id;
    at.live.ledger_paused = true;
    let why = at.launch(&mut auto, NOW).unwrap_err();
    assert_eq!(why, StopReason::NotAllowed);
    auto.give_up(&why, NOW);
    at.live.ledger_paused = false;
    assert!(matches!(
        store.begin_attempt(SLUG, id, &branch(), NOW + 1).unwrap(),
        Launch::Refused(_)
    ));

    // The project points at another checkout, or another remote, since the
    // reservation: it launches there for nobody, the click included.
    let mut click = reserve(&store, &at.ledger, FixOrigin::User, NOW + 2).unwrap();
    for moved in [
        Repository {
            root: "/work/fork".into(),
            remote: None,
        },
        Repository {
            remote: Some("https://github.com/o/fork".into()),
            ..repo()
        },
    ] {
        at.repository = moved;
        assert_eq!(
            at.launch(&mut click, NOW + 2),
            Err(StopReason::OtherRepository)
        );
    }
    assert_eq!(launched(&store), 0);
}

// ---- settled by what was seen ------------------------------------------------------

#[test]
fn a_started_fix_is_settled_by_what_was_seen_never_by_a_report() {
    let cases = [
        (true, false, AttemptState::Verified),
        (true, true, AttemptState::Uncertain),
        (false, false, AttemptState::Uncertain),
    ];
    for (recorded, unconfirmed, expected) in cases {
        let dir = tempfile::tempdir().unwrap();
        let store = DoppelStore::new(dir.path());
        let ledger = book(card(), "d1");
        let mut attempt = reserve(&store, &ledger, FixOrigin::Auto, NOW).unwrap();
        AtLaunch::new(ledger.clone())
            .launch(&mut attempt, NOW)
            .unwrap();
        attempt.record(&session(SESSION), NOW + 1);
        let settled = settle_started(attempt, recorded, unconfirmed, NOW + 2).unwrap();
        let case = (recorded, unconfirmed);
        assert_eq!(settled.state, expected, "{case:?}");
        assert_eq!(settled.evidence.session.as_deref(), Some(SESSION));
        assert_eq!(settled.evidence.branch, branch().branch);
        assert_eq!(launched(&store), 1);
        // Left uncertain: doppel's own starts no other meanwhile.
        if expected == AttemptState::Uncertain {
            assert!(reserve(&store, &ledger, FixOrigin::Auto, NOW + 3).is_err());
        }
    }
}

#[test]
fn known_failures_bound_doppels_own_retries_and_never_the_click() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let ledger = book(card(), "d1");
    let mut at_ms = NOW;
    for n in 0..MAX_AUTO_FAILURES {
        let mut attempt = reserve(&store, &ledger, FixOrigin::Auto, at_ms).unwrap();
        assert_eq!(attempt.attempt().generation, n + 1);
        if n == 1 {
            // This one launched, and its session could not start.
            AtLaunch::new(ledger.clone())
                .launch(&mut attempt, at_ms)
                .unwrap();
        }
        let error = failed(attempt, NO_WORKTREE, "no space left on device", at_ms);
        assert_eq!(error, FixError::Failed("no space left on device".into()));
        // Within the hour after a known failure: no retry of its own.
        let refused = reserve(&store, &ledger, FixOrigin::Auto, at_ms + 1).unwrap_err();
        let why = if n + 1 < MAX_AUTO_FAILURES {
            ClaimRefusal::CoolingDown { until_ms: 0 }
        } else {
            ClaimRefusal::RetryLimit
        };
        assert_eq!(refused, refusal_text(why));
        at_ms += RETRY_AFTER_FAILURE_MS;
    }
    assert_eq!(
        reserve(&store, &ledger, FixOrigin::Auto, at_ms).unwrap_err(),
        refusal_text(ClaimRefusal::RetryLimit)
    );
    assert_eq!(launched(&store), 1);
    // The owner's click still starts one.
    assert!(reserve(&store, &ledger, FixOrigin::User, at_ms).is_ok());
}

#[test]
fn a_fix_cut_off_by_a_quit_is_reconciled_by_its_exact_session_and_never_retried_blindly() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let ledger = book(card(), "d1");

    // Cut off before the launch: nothing happened outside SQLite. Cancelled,
    // which is no failure: the next request reserves at once.
    std::mem::forget(reserve(&store, &ledger, FixOrigin::Auto, NOW).unwrap());
    assert_eq!(
        restart(&store, &ledger, SessionSeen::Gone, NOW + 10),
        vec![AttemptState::Cancelled]
    );
    assert_eq!(launched(&store), 0);

    // Cut off after its session started and the card recorded it, before the
    // attempt settled: the result is adopted once, by its session.
    let mut started = reserve(&store, &ledger, FixOrigin::Auto, NOW + 20).unwrap();
    assert_eq!(started.attempt().generation, 2);
    AtLaunch::new(ledger.clone())
        .launch(&mut started, NOW + 21)
        .unwrap();
    started.record(&session(SESSION), NOW + 22);
    let id = started.attempt().id;
    std::mem::forget(started);
    let mut recorded = ledger.clone();
    assert!(mark_fix_started(
        &mut recorded,
        ID,
        &started_fix(SESSION),
        FixOrigin::Auto,
        NOW + 23
    ));
    assert_eq!(
        restart(&store, &recorded, SessionSeen::Gone, NOW + 30),
        vec![AttemptState::Verified]
    );
    let receipts: Vec<(ReceiptEffect, bool)> = store
        .attempt_receipts(SLUG, id)
        .iter()
        .map(|r| (r.effect, r.adopted))
        .collect();
    assert_eq!(
        receipts,
        vec![
            (ReceiptEffect::Launched, false),
            (ReceiptEffect::Verified, true)
        ]
    );
    // Nothing is left for the next start, and the card reopened at the same
    // evidence shares that result: no second fix.
    assert!(restart(&store, &recorded, SessionSeen::Gone, NOW + 31).is_empty());
    assert_eq!(
        reserve(&store, &ledger, FixOrigin::Auto, NOW + 32).unwrap_err(),
        "a fix for the same evidence started already"
    );

    // Cut off after its session started, before the card recorded it: its
    // own session is there.
    let fresh = book(card(), "d2");
    let mut cut = reserve(&store, &fresh, FixOrigin::Auto, NOW + 40).unwrap();
    AtLaunch::new(fresh.clone())
        .launch(&mut cut, NOW + 41)
        .unwrap();
    cut.record(&session("raum-codex-10"), NOW + 42);
    std::mem::forget(cut);
    let working = SessionSeen::State(AgentState::Working);
    assert_eq!(
        restart(&store, &fresh, working, NOW + 50),
        vec![AttemptState::Verified]
    );

    // Cut off after the launch, before anything identifies its session:
    // nothing shows whether it started. Uncertain, and nothing of doppel's
    // own starts it again.
    let unknown = book(card(), "d3");
    let mut dark = reserve(&store, &unknown, FixOrigin::Auto, NOW + 60).unwrap();
    AtLaunch::new(unknown.clone())
        .launch(&mut dark, NOW + 61)
        .unwrap();
    std::mem::forget(dark);
    assert_eq!(
        restart(&store, &unknown, SessionSeen::Gone, NOW + 70),
        vec![AttemptState::Uncertain]
    );
    let uncertain = Attempt {
        state: AttemptState::Uncertain,
        ..Attempt::default()
    };
    assert_eq!(
        reserve(&store, &unknown, FixOrigin::Auto, NOW + 71).unwrap_err(),
        joined_text(&uncertain)
    );
    // Only the owner's click tries it again, as the next generation.
    let again = reserve(&store, &unknown, FixOrigin::User, NOW + 72).unwrap();
    assert_eq!(again.attempt().generation, 2);
    // One paid start per launch, however each ended.
    assert_eq!(launched(&store), 3);
}

// ---- sources that stop asking; the owner's "Not now" and their hand-back ----------

#[test]
fn withdrawing_one_source_leaves_the_fix_another_asks_for() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let ledger = book(card(), "d1");
    let outcome = |ledger: &Ledger, reference: &str| ReserveRequest {
        source: SourceRef {
            kind: SourceKind::Outcome,
            reference: reference.into(),
            provenance: Provenance::Automatic,
            ..SourceRef::default()
        },
        ..fix_request(repo(), ledger, &ledger.items[0], false)
    };

    // doppel's own escalation and an outcome's step ask for the same fix;
    // the outcome is cancelled before it launches.
    let mut fix = reserve(&store, &ledger, FixOrigin::Auto, NOW).unwrap();
    let joined = claim(&store, SLUG, &outcome(&ledger, "outcome:7#ci"), NOW).unwrap();
    assert!(matches!(joined, Claimed::Joined(_)));
    let withdrawn = withdraw(&store, SLUG, "outcome:7#ci");
    assert_eq!(withdrawn.len(), 1);
    assert!(withdrawn[0].carried && !withdrawn[0].attempt_cancelled);
    assert_eq!(
        AtLaunch::new(ledger.clone()).launch(&mut fix, NOW + 1),
        Ok(DecisionMode::Automatic)
    );

    // A fix the withdrawn source alone asked for is cancelled before it
    // starts, and does not launch.
    let newer = book(card(), "d2");
    let request = outcome(&newer, "outcome:8#ci");
    let Claimed::Start(mut alone) = claim(&store, SLUG, &request, NOW + 2).unwrap() else {
        panic!("a new attempt");
    };
    let withdrawn = withdraw(&store, SLUG, "outcome:8#ci");
    assert!(withdrawn[0].attempt_cancelled && !withdrawn[0].carried);
    assert_eq!(
        AtLaunch::new(newer).launch(&mut alone, NOW + 3),
        Err(StopReason::NoSource)
    );
    assert_eq!(launched(&store), 1);
}

#[test]
fn not_now_holds_the_fix_until_the_owners_own_click_hands_it_back() {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    let store = svc.store();
    svc.mutate(SLUG, |ledger, now| {
        ledger.items.push(DoppelItem {
            created_at_ms: now,
            updated_at_ms: now,
            ..card()
        });
        ledger.facts.insert("ci:build".into(), fact("d1"));
        true
    });

    // Reserved before the click, launched after it: it does not launch.
    let mut reserved = reserve(store, &svc.ledger(SLUG), FixOrigin::Auto, NOW).unwrap();
    let id = reserved.attempt().id;
    assert!(fix_not_now(&svc, SLUG, ID, &repo()));
    assert!(!fix_not_now(&svc, SLUG, ID, &repo()), "said once");
    assert!(store.is_held(SLUG, &card_subject(ID), AttemptAction::Fix));
    let ledger = svc.ledger(SLUG);
    assert!(ledger.items[0].fix_not_now);
    assert!(
        AtLaunch::new(ledger.clone())
            .launch(&mut reserved, NOW + 1)
            .is_err()
    );
    drop(reserved);
    assert_eq!(state(store, id), AttemptState::Cancelled);
    assert_eq!(launched(store), 0);

    // Fixes allowed on their own, the card's flag gone some other way, new
    // evidence: none lifts the owner's hold.
    let mut cleared = book(card(), "d2");
    cleared.items[0].fix_not_now = false;
    assert_eq!(
        reserve(store, &cleared, FixOrigin::Auto, NOW + 2).unwrap_err(),
        refusal_text(ClaimRefusal::HeldByOwner)
    );

    // The owner's own click starts one over it; once its session runs, their
    // decision hands the card's fix back.
    let mut click = reserve(store, &ledger, FixOrigin::User, NOW + 3).unwrap();
    assert_eq!(
        AtLaunch::new(ledger.clone()).launch(&mut click, NOW + 3),
        Ok(DecisionMode::Owner)
    );
    settle_started(click, true, false, NOW + 4);
    assert!(hand_back_on_click(store, SLUG, ID) >= 1);
    assert!(!store.is_held(SLUG, &card_subject(ID), AttemptAction::Fix));
    assert!(reserve(store, &book(card(), "d3"), FixOrigin::Auto, NOW + 5).is_ok());
}

// ---- where the dispatch path does it ---------------------------------------------------

#[test]
fn the_fix_is_reserved_before_its_worktree_and_checked_right_before_its_session() {
    let start = start_fix_source();
    let at = |needle: &str| {
        start
            .find(needle)
            .unwrap_or_else(|| panic!("{needle} in start_fix"))
    };
    let order = [
        "let job = plan_fix(",
        "reserve_fix(",
        "svc.begin_activity(",
        "worker_worktree(",
        "launch_fix(&mut attempt",
        "spawn_background(",
        "attempt.record(&session",
    ];
    for pair in order.windows(2) {
        assert!(at(pair[0]) < at(pair[1]), "{} before {}", pair[0], pair[1]);
    }
    // Each way it does not start after the reservation settles its attempt.
    for settles in [
        "failed(attempt, NO_WORKTREE",
        "failed(attempt, NO_PLACE",
        "failed(attempt, NO_FLAGS",
        "failed(attempt, NO_SESSION",
        "attempt.give_up(&StopReason::NotAllowed",
        "attempt.give_up(&why",
    ] {
        assert_eq!(start.matches(settles).count(), 1, "{settles}");
    }
    // Settled once, after the card records the fix; the owner's click hands
    // the card back only once it started.
    let source = include_str!("dispatch.rs");
    let record = source.find("let recorded = record_fix_started(").unwrap();
    let settle = source.find("settle_started(attempt, recorded,").unwrap();
    let hand_back = source
        .find("hand_back_on_click(svc.store(), slug, item_id)")
        .unwrap();
    assert!(record < settle && settle < hand_back);
    assert_eq!(source.matches("settle_started(attempt,").count(), 1);
    assert!(source[settle..hand_back].contains("origin == FixOrigin::User && recorded"));
}
