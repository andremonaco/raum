use super::*;
use crate::doppel::model::{Reported, Response};

const NOW: u64 = 1_796_000_000_000;
const HOUR: u64 = 60 * 60 * 1000;
const DAY: u64 = 24 * HOUR;
const KEY: &str = "ci:ci";

fn wf(workflow_id: u64) -> WorkflowRef {
    WorkflowRef {
        repo_id: "R_kgDOAbc".into(),
        repo: "acme/app".into(),
        workflow_id,
        workflow: "ci".into(),
        branch: "main".into(),
    }
}

fn run(run_id: u64) -> RunRef {
    RunRef {
        run_id,
        head_sha: format!("abc{run_id:04}def0123456789"),
        url: format!("https://github.com/acme/app/actions/runs/{run_id}"),
        event: "push".into(),
    }
}

fn condition(id: &str, key: &str, created_at_ms: u64, state: DutyState) -> Duty {
    Duty {
        id: id.into(),
        kind: DutyKind::Condition,
        subject: key.into(),
        state,
        created_at_ms,
        closed_at_ms: (!state.is_live()).then_some(created_at_ms + HOUR),
        ..Duty::default()
    }
}

fn observed(entries: Vec<(&str, Seen)>) -> CiObservation {
    CiObservation {
        repo_id: "R_kgDOAbc".into(),
        repo: "acme/app".into(),
        default_branch: "main".into(),
        workflows: entries
            .into_iter()
            .map(|(k, s)| (k.to_string(), s))
            .collect(),
    }
}

fn failing(workflow_id: u64, run_id: u64) -> Seen {
    Seen::Run {
        workflow: wf(workflow_id),
        run: run(run_id),
        failing: true,
    }
}

fn incident(id: &str, run_id: u64, opened_at_ms: u64, state: IncidentState) -> Incident {
    Incident {
        id: id.into(),
        key: KEY.into(),
        workflow: wf(1),
        run: run(run_id),
        opened_at_ms,
        bound_at_ms: opened_at_ms,
        state,
        closed_at_ms: (state != IncidentState::Open).then_some(opened_at_ms + HOUR),
        quarantine: None,
    }
}

fn bound(changes: &[IncidentChange]) -> Vec<&Incident> {
    changes
        .iter()
        .filter_map(|c| match c {
            IncidentChange::Bind(i) => Some(i.as_ref()),
            _ => None,
        })
        .collect()
}

// ---- Incidents --------------------------------------------------------------

#[test]
fn branch_keys_are_default_branch_workflows_only() {
    assert!(is_branch_key("ci:ci"));
    assert!(is_branch_key("ci:Build and test"));
    assert!(!is_branch_key("ci:ci@release"));
    assert!(!is_branch_key("ci:"));
    assert!(!is_branch_key("pr:12"));
    assert!(!is_branch_key("cix:ci"));
}

#[test]
fn a_failing_condition_is_bound_once() {
    let seen = observed(vec![(KEY, failing(1, 7))]);
    let duties = [condition("d1", KEY, NOW, DutyState::Open)];
    let changes = sync_incidents(Some(&seen), &duties, &[], NOW - DAY, NOW + 1);
    let b = bound(&changes);
    assert_eq!(b.len(), 1);
    let inc = b[0];
    assert_eq!(inc.id, "d1");
    assert_eq!(inc.workflow.scope(), "R_kgDOAbc#1");
    assert_eq!(inc.run.run_id, 7);
    assert_eq!(inc.opened_at_ms, NOW);
    assert_eq!(inc.bound_at_ms, NOW + 1);
    assert!(inc.counts());
    // Another poll, a restart, the same delivery again: nothing new.
    let again = sync_incidents(
        Some(&seen),
        &duties,
        std::slice::from_ref(inc),
        NOW - DAY,
        NOW + 2,
    );
    assert!(again.is_empty(), "{again:?}");
}

#[test]
fn what_cannot_be_told_apart_never_counts() {
    let duties = [condition("d1", KEY, NOW, DutyState::Open)];
    // Started before identities were recorded.
    let seen = observed(vec![(KEY, failing(1, 7))]);
    let legacy = sync_incidents(Some(&seen), &duties, &[], NOW + 1, NOW + 2);
    assert_eq!(bound(&legacy)[0].quarantine.as_deref(), Some(LEGACY));
    assert!(!bound(&legacy)[0].counts());
    // Two workflows with one name.
    let shared = observed(vec![(
        KEY,
        Seen::Ambiguous {
            why: SHARED_NAME.into(),
        },
    )]);
    let amb = sync_incidents(Some(&shared), &duties, &[], 0, NOW + 2);
    let inc = bound(&amb)[0];
    assert_eq!(inc.quarantine.as_deref(), Some(SHARED_NAME));
    assert_eq!(inc.workflow.workflow_id, 0);
    assert!(!inc.counts());
    // GitHub gave no workflow id.
    let no_id = observed(vec![(KEY, failing(0, 7))]);
    let unknown = sync_incidents(Some(&no_id), &duties, &[], 0, NOW + 2);
    assert_eq!(bound(&unknown)[0].quarantine.as_deref(), Some(SHARED_NAME));
}

#[test]
fn a_rerun_or_a_failure_without_recovery_is_no_new_incident() {
    let duties = [condition("d2", KEY, NOW + DAY, DutyState::Open)];
    // The same run, rerun, after a recovery.
    let recovered = [incident("d1", 7, NOW, IncidentState::Recovered)];
    let seen = observed(vec![(KEY, failing(1, 7))]);
    let rerun = sync_incidents(Some(&seen), &duties, &recovered, 0, NOW + DAY + 1);
    assert_eq!(bound(&rerun)[0].quarantine.as_deref(), Some(RERUN));
    // A new run, but CI was never seen passing since the last failure.
    let dropped = [incident("d1", 7, NOW, IncidentState::Dropped)];
    let seen = observed(vec![(KEY, failing(1, 8))]);
    let no_rec = sync_incidents(Some(&seen), &duties, &dropped, 0, NOW + DAY + 1);
    assert_eq!(bound(&no_rec)[0].quarantine.as_deref(), Some(NO_RECOVERY));
    // A new run after a confirmed recovery counts.
    let fresh = sync_incidents(Some(&seen), &duties, &recovered, 0, NOW + DAY + 1);
    assert!(bound(&fresh)[0].counts());
}

#[test]
fn release_tags_passing_runs_and_partial_polls_bind_nothing() {
    let duties = [
        condition("d1", "ci:ci@release", NOW, DutyState::Open),
        condition("d2", "ci:lint", NOW, DutyState::Open),
        condition("d3", "ci:docs", NOW, DutyState::Open),
    ];
    let seen = observed(vec![
        ("ci:ci@release", failing(1, 7)),
        (
            "ci:lint",
            Seen::Run {
                workflow: wf(2),
                run: run(9),
                failing: false,
            },
        ),
        // `ci:docs` is not in this poll: unknown, not passing.
    ]);
    let changes = sync_incidents(Some(&seen), &duties, &[], 0, NOW + 1);
    assert!(changes.is_empty(), "{changes:?}");
    // CI not read at all this beat: nothing bound either.
    let duties = [condition("d4", KEY, NOW, DutyState::Open)];
    assert!(sync_incidents(None, &duties, &[], 0, NOW + 1).is_empty());
}

#[test]
fn an_incident_closes_with_its_condition() {
    let open = [
        incident("d1", 7, NOW, IncidentState::Open),
        incident("d2", 8, NOW, IncidentState::Open),
        incident("d3", 9, NOW, IncidentState::Open),
        incident("d4", 10, NOW, IncidentState::Open),
    ];
    let duties = [
        condition("d1", KEY, NOW, DutyState::Done),
        condition("d2", KEY, NOW, DutyState::Dropped),
        condition("d4", KEY, NOW, DutyState::Open),
    ];
    let changes = sync_incidents(None, &duties, &open, 0, NOW + DAY);
    assert_eq!(
        changes,
        vec![
            IncidentChange::Close {
                id: "d1".into(),
                state: IncidentState::Recovered,
                at_ms: NOW + HOUR,
            },
            IncidentChange::Close {
                id: "d2".into(),
                state: IncidentState::Dropped,
                at_ms: NOW + HOUR,
            },
            // Gone (pruned): not a recovery.
            IncidentChange::Close {
                id: "d3".into(),
                state: IncidentState::Dropped,
                at_ms: NOW + DAY,
            },
        ]
    );
}

#[test]
fn a_name_that_now_reads_as_another_workflow_is_quarantined() {
    let open = [incident("d1", 7, NOW, IncidentState::Open)];
    let duties = [condition("d1", KEY, NOW, DutyState::Open)];
    for seen in [
        failing(2, 11),
        Seen::Ambiguous {
            why: SHARED_NAME.into(),
        },
    ] {
        let obs = observed(vec![(KEY, seen)]);
        let changes = sync_incidents(Some(&obs), &duties, &open, 0, NOW + 1);
        assert_eq!(
            changes,
            vec![IncidentChange::Quarantine {
                id: "d1".into(),
                why: SHARED_NAME.into(),
            }]
        );
    }
    // The same workflow failing again in another run is the same incident.
    let obs = observed(vec![(KEY, failing(1, 12))]);
    assert!(sync_incidents(Some(&obs), &duties, &open, 0, NOW + 1).is_empty());
}

// ---- Examples ---------------------------------------------------------------

fn card(id: &str, sources: &[&str]) -> DoppelItem {
    DoppelItem {
        id: id.into(),
        title: "CI is red".into(),
        sources: sources.iter().map(|s| (*s).to_string()).collect(),
        watch: Some("ci".into()),
        ..DoppelItem::default()
    }
}

fn decision(id: &str, item: &str, at_ms: u64, verdict: &str) -> Duty {
    Duty {
        id: id.into(),
        kind: DutyKind::Decision,
        subject: format!("decision:{item}@{at_ms}"),
        item_id: Some(item.into()),
        created_at_ms: at_ms,
        evidence: vec![Evidence {
            source: EvidenceSource::Research,
            at_ms,
            text: format!("The report decided {verdict}: the cache key changed."),
            ..Evidence::default()
        }],
        ..Duty::default()
    }
}

struct Case {
    item: DoppelItem,
    manual: bool,
    incidents: Vec<Incident>,
    decision: Option<Duty>,
    requests: Vec<OwnerRequest>,
}

impl Case {
    fn new() -> Self {
        Self {
            item: card("c1", &[KEY]),
            manual: true,
            incidents: vec![incident("d1", 7, NOW, IncidentState::Open)],
            decision: Some(decision("x1", "c1", NOW + 2 * HOUR, "fix")),
            requests: vec![OwnerRequest {
                cited: Cited::Episode(5),
                at_ms: NOW + HOUR,
            }],
        }
    }

    fn run(&self) -> Result<Example, NoExample> {
        example_for(&Investigation {
            item: &self.item,
            manual: self.manual,
            incidents: &self.incidents,
            decision: self.decision.as_ref(),
            requests: &self.requests,
            now_ms: NOW + DAY,
        })
    }
}

#[test]
fn an_example_is_linked_by_ids() {
    let ex = Case::new().run().unwrap();
    assert_eq!(ex.incident_id, "d1");
    assert_eq!(ex.workflow, wf(1));
    assert_eq!(ex.run.run_id, 7);
    assert_eq!(ex.failed_at_ms, NOW);
    assert_eq!(ex.request, Some(Cited::Episode(5)));
    assert_eq!(ex.requested_at_ms, NOW + HOUR);
    assert_eq!(ex.item_id, "c1");
    assert_eq!(ex.decision_id, "x1");
    assert_eq!(ex.decided_at_ms, NOW + 2 * HOUR);
    assert_eq!(ex.verdict, "fix");
    assert_eq!(ex.expires_at_ms, NOW + EXAMPLE_WINDOW_MS);
    assert_eq!(ex.disposition, Disposition::Eligible);
    // No text of the card, request or report is in it.
    let json = serde_json::to_string(&ex).unwrap();
    assert!(
        !json.contains("CI is red") && !json.contains("cache key"),
        "{json}"
    );
}

#[test]
fn the_newest_request_before_the_decision_is_the_one() {
    let mut case = Case::new();
    case.requests.push(OwnerRequest {
        cited: Cited::Said(9),
        at_ms: NOW + 90 * 60 * 1000,
    });
    // After the decision: not what started it.
    case.requests.push(OwnerRequest {
        cited: Cited::Episode(6),
        at_ms: NOW + 3 * HOUR,
    });
    assert_eq!(case.run().unwrap().request, Some(Cited::Said(9)));
}

#[test]
fn what_is_no_example() {
    let mut case = Case::new();
    case.manual = false;
    assert_eq!(case.run(), Err(NoExample::Autonomous));

    let mut case = Case::new();
    case.item.outside_input = true;
    assert_eq!(case.run(), Err(NoExample::Outside));

    for sources in [&[][..], &["ci:ci@release"][..], &[KEY, "ci:lint"][..]] {
        let mut case = Case::new();
        case.item = card("c1", sources);
        assert_eq!(case.run(), Err(NoExample::NotCi), "{sources:?}");
    }

    let mut case = Case::new();
    case.decision = None;
    assert_eq!(case.run(), Err(NoExample::Unfinished));
    let mut case = Case::new();
    case.decision = Some(decision("x1", "other", NOW + 2 * HOUR, "fix"));
    assert_eq!(case.run(), Err(NoExample::Unfinished));

    let mut case = Case::new();
    case.requests.clear();
    assert_eq!(case.run(), Err(NoExample::NoRequest));

    // Asked before the incident opened.
    let mut case = Case::new();
    case.requests[0].at_ms = NOW - HOUR;
    assert_eq!(case.run(), Err(NoExample::NoIncident));

    let mut case = Case::new();
    case.incidents[0].quarantine = Some(RERUN.into());
    assert_eq!(case.run(), Err(NoExample::Quarantined(RERUN.into())));
}

#[test]
fn verdicts_are_read_from_the_line_code_wrote() {
    for v in ["fix", "ask", "unfounded"] {
        assert_eq!(verdict_of(&decision("x", "c", NOW, v)), v);
    }
    let mut none = decision("x", "c", NOW, "fix");
    none.evidence[0].text = "The report ended without a decision.".into();
    assert_eq!(verdict_of(&none), "none");
    // Only a research line counts.
    let mut other = decision("x", "c", NOW, "fix");
    other.evidence[0].source = EvidenceSource::Model;
    assert_eq!(verdict_of(&other), "none");
}

// ---- Offers -----------------------------------------------------------------

fn example(id: &str, workflow_id: u64, failed_at_ms: u64, request: i64) -> Example {
    Example {
        incident_id: id.into(),
        workflow: wf(workflow_id),
        run: run(failed_at_ms / DAY),
        failed_at_ms,
        request: Some(Cited::Episode(request)),
        requested_at_ms: failed_at_ms + HOUR,
        item_id: format!("card-{id}"),
        decision_id: format!("x-{id}"),
        decided_at_ms: failed_at_ms + 2 * HOUR,
        verdict: "fix".into(),
        expires_at_ms: failed_at_ms + EXAMPLE_WINDOW_MS,
        disposition: Disposition::Eligible,
        offer_id: None,
    }
}

fn three() -> Vec<Example> {
    vec![
        example("d1", 1, NOW, 1),
        example("d2", 1, NOW + DAY, 2),
        example("d3", 1, NOW + 2 * DAY, 3),
    ]
}

struct Offer {
    examples: Vec<Example>,
    responsibilities: Vec<Responsibility>,
    research: Autonomy,
    on: bool,
    own_starts: Vec<(String, u64)>,
    withdrawn: BTreeSet<Cited>,
    now_ms: u64,
}

impl Offer {
    fn new(examples: Vec<Example>) -> Self {
        Self {
            examples,
            responsibilities: Vec::new(),
            research: Autonomy::Auto,
            on: true,
            own_starts: Vec::new(),
            withdrawn: BTreeSet::new(),
            now_ms: NOW + 3 * DAY,
        }
    }

    fn due(&self) -> Option<NewOffer> {
        offer_due(&OfferCheck {
            examples: &self.examples,
            responsibilities: &self.responsibilities,
            research: self.research,
            on: self.on,
            own_starts: &self.own_starts,
            withdrawn: &self.withdrawn,
            now_ms: self.now_ms,
        })
    }
}

fn ids(offer: &NewOffer) -> Vec<&str> {
    offer
        .examples
        .iter()
        .map(|e| e.incident_id.as_str())
        .collect()
}

#[test]
fn three_examples_of_one_workflow_make_one_question() {
    let offer = Offer::new(three()).due().unwrap();
    assert_eq!(offer.workflow, wf(1));
    assert_eq!(ids(&offer), ["d1", "d2", "d3"]);
    // Two are not enough.
    assert!(Offer::new(three()[..2].to_vec()).due().is_none());
    // The newest three are shown, oldest first.
    let mut four = three();
    four.insert(0, example("d0", 1, NOW - DAY, 4));
    assert_eq!(ids(&Offer::new(four).due().unwrap()), ["d1", "d2", "d3"]);
    // Two workflows: three of each make one question, the most recent.
    let mut both = three();
    both.extend([
        example("e1", 2, NOW + DAY / 2, 5),
        example("e2", 2, NOW + 2 * DAY, 6),
        example("e3", 2, NOW + 3 * DAY, 7),
    ]);
    assert_eq!(Offer::new(both).due().unwrap().workflow.workflow_id, 2);
}

#[test]
fn no_question_where_it_saves_no_step_or_may_not_run() {
    let mut off = Offer::new(three());
    off.on = false;
    assert!(off.due().is_none());
    for research in [Autonomy::Off, Autonomy::Ask] {
        let mut o = Offer::new(three());
        o.research = research;
        assert!(o.due().is_none(), "{research:?}");
    }
    // doppel already investigated one of these failures on its own.
    let mut own = Offer::new(three());
    own.own_starts = vec![(wf(1).scope(), NOW + DAY)];
    assert!(own.due().is_none());
    // Before the oldest example, or another workflow: no matter.
    own.own_starts = vec![(wf(1).scope(), NOW - 1), (wf(2).scope(), NOW + DAY)];
    assert!(own.due().is_some());
}

#[test]
fn only_valid_unreserved_examples_count() {
    // An undone request.
    let mut withdrawn = Offer::new(three());
    withdrawn.withdrawn.insert(Cited::Episode(2));
    assert!(withdrawn.due().is_none());
    // Out of the window.
    let mut old = Offer::new(three());
    old.now_ms = NOW + EXAMPLE_WINDOW_MS + 1;
    assert!(old.due().is_none());
    // Already shown in a question, or forgotten.
    for d in [
        Disposition::Offered,
        Disposition::Adopted,
        Disposition::Declined,
        Disposition::Forgotten,
        Disposition::Withdrawn,
    ] {
        let mut ex = three();
        ex[1].disposition = d;
        assert!(Offer::new(ex).due().is_none(), "{d:?}");
    }
    // Unknown ids never group.
    let mut unknown = three();
    for e in &mut unknown {
        e.workflow.workflow_id = 0;
    }
    assert!(Offer::new(unknown).due().is_none());
}

#[test]
fn a_question_asked_answered_or_stopped_blocks_another() {
    let offer = Offer::new(three()).due().unwrap();
    let row = Responsibility::offered(&offer, "q".into(), None, NOW);
    for status in [
        Status::Offered,
        Status::Active,
        Status::Declined,
        Status::Stopped,
    ] {
        let mut o = Offer::new(three());
        o.responsibilities = vec![Responsibility {
            status,
            ..row.clone()
        }];
        assert!(o.due().is_none(), "{status:?}");
    }
    for status in [Status::Forgotten, Status::Withdrawn] {
        let mut o = Offer::new(three());
        o.responsibilities = vec![Responsibility {
            status,
            ..row.clone()
        }];
        assert!(o.due().is_some(), "{status:?}");
    }
}

#[test]
fn reserved_cards_are_those_of_a_question() {
    let mut ex = three();
    ex[0].disposition = Disposition::Offered;
    ex[1].disposition = Disposition::Withdrawn;
    ex[2].disposition = Disposition::Declined;
    assert_eq!(
        reserved_items(&ex),
        BTreeSet::from(["card-d1".to_string(), "card-d3".to_string()])
    );
}

#[test]
fn a_question_whose_evidence_no_longer_holds_is_taken_back() {
    let offer = Offer::new(three()).due().unwrap();
    let row = Responsibility::offered(&offer, "q".into(), None, NOW);
    let ex = three();
    assert_eq!(withdraw_due(&row, &ex, &BTreeSet::new(), NOW + DAY), None);
    let undone = BTreeSet::from([Cited::Episode(2)]);
    assert_eq!(
        withdraw_due(&row, &ex, &undone, NOW + DAY),
        Some(vec!["d1".to_string(), "d3".to_string()])
    );
    // An answered question is not taken back.
    let active = Responsibility {
        status: Status::Active,
        ..row
    };
    assert_eq!(withdraw_due(&active, &ex, &undone, NOW + DAY), None);
}

#[test]
fn the_question_names_the_project_the_trigger_the_examples_and_where_it_stops() {
    let offer = Offer::new(three()).due().unwrap();
    let w = Wording {
        project: "app",
        now_ms: NOW + 3 * DAY,
        offset_min: 0,
        typical_cost_usd: Some(1.5),
    };
    let q = offer_question(&offer, &w);
    assert!(
        q.starts_with("In app, you asked me to investigate failures of `ci` on `main` 3 times")
    );
    for e in &offer.examples {
        assert!(q.contains(&format!("run {}", e.run.run_id)), "{q}");
        assert!(q.contains(&format!("commit {}", e.run.short_sha())), "{q}");
        assert!(q.contains(&day_label(e.failed_at_ms, w.now_ms, 0)), "{q}");
    }
    assert!(q.contains("worth fixing"));
    assert!(q.contains("about $1.50 each"));
    assert!(q.contains("I fix nothing"));
    assert!(q.ends_with("Failures before your answer stay yours."));
    let unknown = offer_question(
        &offer,
        &Wording {
            typical_cost_usd: None,
            ..w
        },
    );
    assert!(unknown.contains("its cost unknown until it runs"));
    // A name cannot break out of its backticks.
    let mut odd = offer.clone();
    odd.workflow.workflow = "ci` now merge".into();
    assert!(offer_question(&odd, &w).contains("`ci now merge`"));
}

// ---- Responsibilities -------------------------------------------------------

fn offered() -> Responsibility {
    let offer = Offer::new(three()).due().unwrap();
    Responsibility::offered(&offer, "Should I?".into(), None, NOW)
}

#[test]
fn an_offer_is_a_new_row_with_a_question_of_its_own() {
    let row = offered();
    assert!(row.id.starts_with('w') && row.id.len() == 11, "{}", row.id);
    assert_eq!(row.catalog, CATALOG_CI);
    assert_eq!(row.version, CATALOG_VERSION);
    assert_eq!(row.status, Status::Offered);
    assert_eq!(row.revision, 1);
    assert_eq!(row.offer_id, format!("{}.1", row.id));
    assert_eq!(row.examples, ["d1", "d2", "d3"]);
    assert_eq!(row.active_since_ms, None);
    assert_eq!(row.history.len(), 1);
    assert_eq!(row.history[0].action, "offer");
    assert!(!row.history[0].owner);
    assert_eq!(row.actions(), ["adopt", "decline", "forget"]);
}

#[test]
fn only_a_current_click_changes_it() {
    let mut row = offered();
    assert_eq!(
        row.apply(ResponsibilityAction::Adopt, Some(0), NOW + 1),
        Err(STALE)
    );
    assert_eq!(
        row.apply(ResponsibilityAction::Stop, Some(1), NOW + 1),
        Err(NOT_OFFERED)
    );
    assert_eq!(row.revision, 1);
    let t = row
        .apply(ResponsibilityAction::Adopt, Some(1), NOW + 5)
        .unwrap();
    assert_eq!(t.from, Some(Status::Offered));
    assert_eq!(t.to, Status::Active);
    assert!(t.owner);
    assert_eq!(row.status, Status::Active);
    // Only failures after the click match.
    assert_eq!(row.active_since_ms, Some(NOW + 5));
    assert_eq!(row.revision, 2);
    // The same click delivered twice: the second is stale.
    assert_eq!(
        row.apply(ResponsibilityAction::Adopt, Some(1), NOW + 6),
        Err(STALE)
    );
    assert_eq!(row.actions(), ["stop", "undo", "forget"]);
}

#[test]
fn stop_undo_and_reopen() {
    let mut row = offered();
    row.apply(ResponsibilityAction::Adopt, None, NOW + 5)
        .unwrap();
    row.apply(ResponsibilityAction::Stop, None, NOW + 10)
        .unwrap();
    assert_eq!(row.status, Status::Stopped);
    assert_eq!(row.active_since_ms, None);
    assert_eq!(row.actions(), ["reopen", "undo", "forget"]);
    // Undoing the stop starts again from now: failures while it was
    // stopped stay the owner's.
    row.apply(ResponsibilityAction::Undo, None, NOW + 20)
        .unwrap();
    assert_eq!(row.status, Status::Active);
    assert_eq!(row.active_since_ms, Some(NOW + 20));
    assert!(!row.can_undo());
    assert_eq!(
        row.apply(ResponsibilityAction::Undo, None, NOW + 21),
        Err(NOTHING_TO_UNDO)
    );
    row.apply(ResponsibilityAction::Stop, None, NOW + 30)
        .unwrap();
    let before = row.offer_id.clone();
    row.message_seq = Some(4);
    row.apply(ResponsibilityAction::Reopen, None, NOW + 40)
        .unwrap();
    assert_eq!(row.status, Status::Offered);
    assert_ne!(row.offer_id, before);
    assert_eq!(row.offer_id, format!("{}.{}", row.id, row.revision));
    assert_eq!(row.offered_at_ms, NOW + 40);
    assert_eq!(row.message_seq, None);
}

#[test]
fn undoing_a_decline_asks_again_and_undoing_an_adopt_runs_nothing() {
    let mut row = offered();
    row.apply(ResponsibilityAction::Decline, None, NOW + 5)
        .unwrap();
    assert_eq!(row.actions(), ["reopen", "undo", "forget"]);
    row.apply(ResponsibilityAction::Undo, None, NOW + 6)
        .unwrap();
    assert_eq!(row.status, Status::Offered);
    let mut row = offered();
    row.apply(ResponsibilityAction::Adopt, None, NOW + 5)
        .unwrap();
    row.apply(ResponsibilityAction::Undo, None, NOW + 6)
        .unwrap();
    assert_eq!(row.status, Status::Offered);
    assert_eq!(row.active_since_ms, None);
}

#[test]
fn forgetting_is_final_until_new_examples_ask_again() {
    let mut row = offered();
    row.apply(ResponsibilityAction::Adopt, None, NOW + 5)
        .unwrap();
    row.apply(ResponsibilityAction::Forget, None, NOW + 6)
        .unwrap();
    assert_eq!(row.status, Status::Forgotten);
    assert_eq!(row.active_since_ms, None);
    assert!(row.actions().is_empty());
    assert_eq!(
        row.apply(ResponsibilityAction::Undo, None, NOW + 7),
        Err(NOTHING_TO_UNDO)
    );
    assert_eq!(
        row.apply(ResponsibilityAction::Forget, None, NOW + 7),
        Err(NOT_OFFERED)
    );
    // New examples ask again in the same row.
    let offer = NewOffer {
        workflow: wf(1),
        examples: vec![
            example("d7", 1, NOW + 10 * DAY, 7),
            example("d8", 1, NOW + 11 * DAY, 8),
            example("d9", 1, NOW + 12 * DAY, 9),
        ],
    };
    let again = Responsibility::offered(&offer, "Again?".into(), Some(&row), NOW + 13 * DAY);
    assert_eq!(again.id, row.id);
    assert_eq!(again.status, Status::Offered);
    assert_eq!(again.revision, row.revision + 1);
    assert_eq!(again.examples, ["d7", "d8", "d9"]);
    assert_eq!(again.history.last().unwrap().from, Some(Status::Forgotten));
}

#[test]
fn code_withdraws_only_what_the_owner_may_not_undo() {
    let mut row = offered();
    let t = row.withdraw(NOW + 1);
    assert!(!t.owner);
    assert_eq!(row.status, Status::Withdrawn);
    assert!(row.actions().is_empty());
    assert_eq!(
        row.apply(ResponsibilityAction::Undo, None, NOW + 2),
        Err(NOTHING_TO_UNDO)
    );
}

#[test]
fn history_is_capped() {
    let mut row = offered();
    for i in 0..30 {
        let action = if i % 2 == 0 {
            ResponsibilityAction::Decline
        } else {
            ResponsibilityAction::Reopen
        };
        row.apply(action, None, NOW + i).unwrap();
    }
    assert_eq!(row.history.len(), HISTORY_KEEP);
    assert_eq!(row.revision, 31);
    assert_eq!(row.history.last().unwrap().revision, 31);
}

#[test]
fn examples_follow_their_question() {
    assert_eq!(disposition_for(Status::Offered), Some(Disposition::Offered));
    assert_eq!(disposition_for(Status::Active), Some(Disposition::Adopted));
    assert_eq!(disposition_for(Status::Stopped), Some(Disposition::Adopted));
    assert_eq!(
        disposition_for(Status::Declined),
        Some(Disposition::Declined)
    );
    assert_eq!(
        disposition_for(Status::Forgotten),
        Some(Disposition::Forgotten)
    );
    assert_eq!(disposition_for(Status::Withdrawn), None);
}

// ---- The next failure -------------------------------------------------------

fn active() -> Responsibility {
    let mut row = offered();
    row.apply(ResponsibilityAction::Adopt, None, NOW + 5 * DAY)
        .unwrap();
    row
}

fn fourth() -> Incident {
    incident("d4", 40, NOW + 6 * DAY, IncidentState::Open)
}

#[test]
fn the_fourth_failure_matches_only_while_accepted_and_after_the_click() {
    let row = active();
    assert!(matches(&row, &fourth()));
    // Opened before or at the click: the owner's.
    let mut early = fourth();
    early.opened_at_ms = NOW + 5 * DAY;
    assert!(!matches(&row, &early));
    // Another workflow, or the release tag.
    let mut other = fourth();
    other.workflow = wf(2);
    assert!(!matches(&row, &other));
    let mut release = fourth();
    release.key = "ci:ci@release".into();
    assert!(!matches(&row, &release));
    // A quarantined, recovered or dropped incident.
    let mut q = fourth();
    q.quarantine = Some(RERUN.into());
    assert!(!matches(&row, &q));
    for state in [IncidentState::Recovered, IncidentState::Dropped] {
        let mut closed = fourth();
        closed.state = state;
        assert!(!matches(&row, &closed));
    }
    // Stopped, declined, or accepted under another catalog version.
    let mut stopped = active();
    stopped
        .apply(ResponsibilityAction::Stop, None, NOW + 7 * DAY)
        .unwrap();
    assert!(!matches(&stopped, &fourth()));
    let mut old = active();
    old.version = CATALOG_VERSION + 1;
    assert!(!matches(&old, &fourth()));
    // Only an offered one: nothing runs before the click.
    assert!(!matches(&offered(), &fourth()));
    let rows = [offered(), row.clone()];
    let incidents = [fourth()];
    assert_eq!(
        owner_of(&rows, &incidents, "d4").map(|(r, _)| r.id.clone()),
        Some(row.id.clone())
    );
    assert!(owner_of(&rows, &incidents, "d9").is_none());
}

struct Facts {
    responsibility: Responsibility,
    incident: Incident,
    run: Option<WorkflowRun>,
    research: Autonomy,
    on: bool,
    card: Option<DoppelItem>,
    investigated: bool,
    fix_live: bool,
    turned_down: bool,
    budget_ok: bool,
}

impl Facts {
    fn new() -> Self {
        Self {
            responsibility: active(),
            incident: fourth(),
            run: None,
            research: Autonomy::Auto,
            on: true,
            card: Some(card("c4", &[KEY])),
            investigated: false,
            fix_live: false,
            turned_down: false,
            budget_ok: true,
        }
    }

    fn decide(&self) -> Dispatch {
        decide(&DispatchFacts {
            responsibility: &self.responsibility,
            incident: &self.incident,
            run: self.run.as_ref(),
            research: self.research,
            on: self.on,
            card: self.card.as_ref(),
            investigated: self.investigated,
            fix_live: self.fix_live,
            turned_down: self.turned_down,
            budget_ok: self.budget_ok,
        })
    }
}

#[test]
fn the_next_failure_is_decided_from_the_current_state() {
    assert_eq!(Facts::new().decide(), Dispatch::Investigate);
    // No card yet: one is written, then it runs.
    let mut f = Facts::new();
    f.card = None;
    assert_eq!(f.decide(), Dispatch::Investigate);
    // Taken already (a second delivery, a restart).
    let mut f = Facts::new();
    f.run = Some(WorkflowRun::new(
        &f.responsibility,
        &f.incident,
        RunState::Started,
        NOW,
    ));
    assert_eq!(f.decide(), Dispatch::Nothing);
    let mut f = Facts::new();
    f.responsibility
        .apply(ResponsibilityAction::Stop, None, NOW + 7 * DAY)
        .unwrap();
    assert_eq!(f.decide(), Dispatch::Nothing);
    let mut f = Facts::new();
    f.on = false;
    assert_eq!(f.decide(), Dispatch::Wait(PAUSED));
    // Off: neither run nor offered, whatever else holds.
    let mut f = Facts::new();
    f.research = Autonomy::Off;
    f.investigated = true;
    assert_eq!(f.decide(), Dispatch::Withhold);
    // Ask: one click left with the owner, nothing spent.
    let mut f = Facts::new();
    f.research = Autonomy::Ask;
    assert_eq!(f.decide(), Dispatch::Handoff);
    let mut f = Facts::new();
    f.investigated = true;
    assert_eq!(f.decide(), Dispatch::Follow(INVESTIGATED));
    let mut f = Facts::new();
    f.card.as_mut().unwrap().research_running = true;
    assert_eq!(f.decide(), Dispatch::Follow(INVESTIGATED));
    for status in [ItemStatus::Claimed, ItemStatus::Landed] {
        let mut f = Facts::new();
        f.card.as_mut().unwrap().status = status;
        assert_eq!(f.decide(), Dispatch::Follow(SESSION));
    }
    let mut f = Facts::new();
    f.fix_live = true;
    assert_eq!(f.decide(), Dispatch::Follow(FIXING));
    let mut f = Facts::new();
    f.card = None;
    f.turned_down = true;
    assert_eq!(f.decide(), Dispatch::Leave);
    // A card made from outside text waits for the owner's click.
    let mut f = Facts::new();
    f.card.as_mut().unwrap().outside_input = true;
    assert_eq!(f.decide(), Dispatch::Handoff);
    let mut f = Facts::new();
    f.budget_ok = false;
    assert_eq!(f.decide(), Dispatch::Wait(BUDGET));
}

#[test]
fn the_picker_sees_each_accepted_failure_once() {
    let row = active();
    let incidents = [
        fourth(),
        incident("d0", 3, NOW, IncidentState::Open),
        Incident {
            workflow: wf(2),
            ..incident("d5", 41, NOW + 6 * DAY, IncidentState::Open)
        },
    ];
    let c = candidates(
        std::slice::from_ref(&row),
        &incidents,
        &[],
        NOW + 6 * DAY,
        0,
    );
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].duty_id, "d4");
    assert_eq!(c[0].rung, Rung::Demand);
    assert_eq!(c[0].kind, WorkKind::Maintain);
    assert_eq!(c[0].due_ms, Some(NOW + 6 * DAY));
    assert_eq!(c[0].since_ms, NOW + 6 * DAY);
    assert!(c[0].reason.contains("`ci` on `main`"), "{}", c[0].reason);
    assert!(c[0].because.starts_with("the developer asked doppel"));
    let taken = [WorkflowRun::new(
        &row,
        &incidents[0],
        RunState::Started,
        NOW,
    )];
    assert!(candidates(&[row], &incidents, &taken, NOW + 6 * DAY, 0).is_empty());
}

#[test]
fn the_card_is_reused_or_written_from_the_incident_alone() {
    let mut ledger = Ledger::default();
    let inc = fourth();
    let (id, added) = ensure_card(&mut ledger, &inc, NOW).unwrap();
    assert!(added);
    let item = ledger.items.iter().find(|i| i.id == id).unwrap();
    assert_eq!(item.sources, [KEY]);
    assert_eq!(item.watch.as_deref(), Some(WATCH_CI));
    assert_eq!(item.kind, ItemKind::Risk);
    assert!(!item.outside_input);
    assert_eq!(item.title, "Workflow `ci` is failing on `main`");
    assert!(item.prompt.contains(&inc.run.head_sha));
    assert!(item.prompt.contains("Read only"));
    // Again: the same card.
    assert_eq!(ensure_card(&mut ledger, &inc, NOW + 1), Some((id, false)));
    assert_eq!(ledger.items.len(), 1);
    // Turned down before and none live: nothing.
    let mut declined = Ledger::default();
    declined.memory.push(Reported {
        id: "old".into(),
        sources: vec![KEY.into()],
        response: Response::Rejected,
        ..Reported::default()
    });
    assert_eq!(ensure_card(&mut declined, &inc, NOW), None);
    assert!(declined.items.is_empty());
}

#[test]
fn the_failure_records_what_was_found_and_that_nothing_is_fixed() {
    let inc = fourth();
    let e = investigated_evidence(&inc, "unfounded", NOW);
    assert_eq!(e.source, EvidenceSource::Research);
    assert_eq!(e.revision.as_deref(), Some(inc.run.head_sha.as_str()));
    assert_eq!(e.url.as_deref(), Some(inc.run.url.as_str()));
    assert!(e.text.contains("run 40"));
    assert!(e.text.contains("not a real problem"));
    assert!(e.text.contains("Nothing is fixed"));
    assert!(e.text.contains("until CI passes again"));
}
