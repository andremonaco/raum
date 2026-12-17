use std::path::Path;

use rusqlite::Connection;

use super::*;
use crate::doppel::Cited;
use crate::doppel::learning::ReplyChoice;
use crate::doppel::store::{DB_FILE, MIGRATIONS, data_tables, project_tables};
use crate::doppel::workflow::{NOT_OFFERED, RERUN, RunRef, STALE, WorkflowRef};

const NOW: u64 = 1_796_000_000_000;
const DAY: u64 = 24 * 60 * 60 * 1000;

fn raw(dir: &Path) -> Connection {
    Connection::open(dir.join(DB_FILE)).unwrap()
}

fn count(conn: &Connection, table: &str, project: &str) -> i64 {
    conn.query_row(
        &format!("SELECT COUNT(*) FROM {table} WHERE project = ?1"),
        [project],
        |r| r.get(0),
    )
    .unwrap()
}

fn wf(workflow_id: u64) -> WorkflowRef {
    WorkflowRef {
        repo_id: "R_kgDOAbc".into(),
        repo: "acme/app".into(),
        workflow_id,
        workflow: "ci".into(),
        branch: "main".into(),
    }
}

fn incident(id: &str, workflow_id: u64, opened_at_ms: u64) -> Incident {
    Incident {
        id: id.into(),
        key: "ci:ci".into(),
        workflow: wf(workflow_id),
        run: RunRef {
            run_id: opened_at_ms / DAY,
            head_sha: "abcdef0123456789".into(),
            url: "https://github.com/acme/app/actions/runs/1".into(),
            event: "push".into(),
        },
        opened_at_ms,
        bound_at_ms: opened_at_ms,
        ..Incident::default()
    }
}

fn example(id: &str, failed_at_ms: u64) -> Example {
    Example {
        incident_id: id.into(),
        workflow: wf(1),
        failed_at_ms,
        request: Some(Cited::Episode(7)),
        requested_at_ms: failed_at_ms + 1,
        item_id: format!("card-{id}"),
        decision_id: format!("x-{id}"),
        decided_at_ms: failed_at_ms + 2,
        verdict: "fix".into(),
        expires_at_ms: failed_at_ms + EXAMPLE_WINDOW_MS,
        ..Example::default()
    }
}

fn offer_of(ids: &[&str]) -> NewOffer {
    NewOffer {
        workflow: wf(1),
        examples: ids
            .iter()
            .enumerate()
            .map(|(i, id)| example(id, NOW + i as u64 * DAY))
            .collect(),
    }
}

/// Three examples recorded and offered; returns the row.
fn offered(store: &DoppelStore) -> Responsibility {
    let offer = offer_of(&["d1", "d2", "d3"]);
    for e in &offer.examples {
        assert!(store.workflow_record_example("p", e).unwrap());
    }
    store
        .workflow_offer("p", &offer, "Should I?", NOW + 3 * DAY)
        .unwrap()
        .unwrap()
}

fn answer(
    store: &DoppelStore,
    id: &str,
    action: ResponsibilityAction,
    expected: Option<u32>,
    now_ms: u64,
) -> Answered {
    store
        .workflow_answer("p", id, action, expected, now_ms)
        .unwrap()
}

fn dispositions(store: &DoppelStore) -> Vec<(String, Disposition)> {
    store
        .workflow_examples("p")
        .into_iter()
        .map(|e| (e.incident_id, e.disposition))
        .collect()
}

#[test]
fn the_migration_is_registered_and_runs_again_harmlessly() {
    assert!(MIGRATIONS.contains(&MIGRATION));
    for table in TABLES {
        assert!(
            project_tables().any(|t| t == table),
            "{table} is not forgotten"
        );
        assert!(data_tables().any(|t| t == table), "{table} is not adopted");
    }
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    offered(&store);
    // A development database brought back to migration 3 runs it again.
    raw(dir.path()).execute_batch(MIGRATION).unwrap();
    assert_eq!(store.workflow_responsibilities("p").len(), 1);
}

#[test]
fn identities_are_recorded_from_the_first_poll_on_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    assert_eq!(store.workflow_capture_since("p", NOW).unwrap(), NOW);
    assert_eq!(store.workflow_capture_since("p", NOW + 5).unwrap(), NOW);
    let restarted = DoppelStore::new(dir.path());
    assert_eq!(restarted.workflow_capture_since("p", NOW + 9).unwrap(), NOW);
    assert_eq!(
        restarted.workflow_capture_since("q", NOW + 9).unwrap(),
        NOW + 9
    );
}

#[test]
fn an_incident_is_bound_once_closed_once_and_stays_quarantined() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let bind = IncidentChange::Bind(Box::new(incident("d1", 1, NOW)));
    assert_eq!(
        store
            .workflow_apply_incidents("p", std::slice::from_ref(&bind), NOW)
            .unwrap(),
        1
    );
    // The same delivery again, after a restart.
    let restarted = DoppelStore::new(dir.path());
    assert_eq!(
        restarted
            .workflow_apply_incidents("p", &[bind], NOW + 1)
            .unwrap(),
        0
    );
    let close = |state| IncidentChange::Close {
        id: "d1".into(),
        state,
        at_ms: NOW + 2,
    };
    assert_eq!(
        store
            .workflow_apply_incidents("p", &[close(IncidentState::Recovered)], NOW + 2)
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .workflow_apply_incidents("p", &[close(IncidentState::Dropped)], NOW + 3)
            .unwrap(),
        0
    );
    let quarantine = |why: &str| IncidentChange::Quarantine {
        id: "d1".into(),
        why: why.into(),
    };
    store
        .workflow_apply_incidents("p", &[quarantine(RERUN)], NOW + 4)
        .unwrap();
    store
        .workflow_apply_incidents("p", &[quarantine("other")], NOW + 5)
        .unwrap();
    let kept = store.workflow_incidents("p");
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].state, IncidentState::Recovered);
    assert_eq!(kept[0].closed_at_ms, Some(NOW + 2));
    assert_eq!(kept[0].quarantine.as_deref(), Some(RERUN));
    // Another project sees none of it.
    assert!(store.workflow_incidents("q").is_empty());
}

#[test]
fn old_incidents_go_but_the_newest_of_each_workflow_stays() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let mut changes = Vec::new();
    for (id, workflow, at) in [
        ("a1", 1, NOW),
        ("a2", 1, NOW + DAY),
        ("a3", 1, NOW + 2 * DAY),
        ("b1", 2, NOW),
        ("open", 3, NOW),
    ] {
        changes.push(IncidentChange::Bind(Box::new(incident(id, workflow, at))));
    }
    for id in ["a1", "a2", "a3", "b1"] {
        changes.push(IncidentChange::Close {
            id: id.into(),
            state: IncidentState::Recovered,
            at_ms: NOW + 3 * DAY,
        });
    }
    store.workflow_apply_incidents("p", &changes, NOW).unwrap();
    assert_eq!(store.workflow_incidents("p").len(), 5);
    store
        .workflow_apply_incidents("p", &[], NOW + KEEP_MS + 3 * DAY)
        .unwrap();
    let ids: Vec<String> = store
        .workflow_incidents("p")
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(ids, ["b1", "open", "a3"]);
}

#[test]
fn an_example_is_kept_once_per_incident_and_expires() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let first = example("d1", NOW);
    assert!(store.workflow_record_example("p", &first).unwrap());
    let mut again = first.clone();
    again.verdict = "ask".into();
    assert!(!store.workflow_record_example("p", &again).unwrap());
    assert_eq!(store.workflow_examples("p")[0].verdict, "fix");
    // Past its window it goes with the next write.
    store
        .workflow_apply_incidents("p", &[], NOW + EXAMPLE_WINDOW_MS)
        .unwrap();
    assert!(store.workflow_examples("p").is_empty());
}

#[test]
fn a_question_reserves_its_examples_and_blocks_another() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let row = offered(&store);
    assert_eq!(row.status, Status::Offered);
    for e in store.workflow_examples("p") {
        assert_eq!(e.disposition, Disposition::Offered);
        assert_eq!(e.offer_id.as_deref(), Some(row.offer_id.as_str()));
    }
    // Asked already: no second question for the workflow.
    let more = offer_of(&["d4", "d5", "d6"]);
    for e in &more.examples {
        store.workflow_record_example("p", e).unwrap();
    }
    assert!(
        store
            .workflow_offer("p", &more, "Again?", NOW + 4 * DAY)
            .unwrap()
            .is_none()
    );
    // Shown examples are not free for a question of their own.
    let dir = tempfile::tempdir().unwrap();
    let fresh = DoppelStore::new(dir.path());
    let offer = offer_of(&["d1", "d2", "d3"]);
    for e in &offer.examples[..2] {
        fresh.workflow_record_example("p", e).unwrap();
    }
    assert!(
        fresh
            .workflow_offer("p", &offer, "Q", NOW)
            .unwrap()
            .is_none(),
        "an example that was never recorded"
    );
    assert!(fresh.workflow_responsibilities("p").is_empty());
}

#[test]
fn only_a_current_answer_applies_and_it_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let row = offered(&store);
    assert_eq!(
        answer(&store, "nope", ResponsibilityAction::Adopt, None, NOW),
        Answered::Missing
    );
    assert_eq!(
        answer(
            &store,
            &row.id,
            ResponsibilityAction::Stop,
            Some(row.revision),
            NOW
        ),
        Answered::Refused(NOT_OFFERED)
    );
    let Answered::Done {
        row: active,
        transition,
    } = answer(
        &store,
        &row.id,
        ResponsibilityAction::Adopt,
        Some(row.revision),
        NOW + 4 * DAY,
    )
    else {
        panic!("not adopted");
    };
    assert_eq!(active.status, Status::Active);
    assert_eq!(active.active_since_ms, Some(NOW + 4 * DAY));
    assert!(transition.owner);
    // The same click again, delivered twice.
    assert_eq!(
        answer(
            &store,
            &row.id,
            ResponsibilityAction::Adopt,
            Some(row.revision),
            NOW
        ),
        Answered::Refused(STALE)
    );
    let restarted = DoppelStore::new(dir.path());
    let rows = restarted.workflow_responsibilities("p");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0], *active);
    assert!(
        dispositions(&restarted)
            .iter()
            .all(|(_, d)| *d == Disposition::Adopted)
    );
}

#[test]
fn stopping_cancels_the_start_waiting_and_takes_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let row = offered(&store);
    let Answered::Done { row: active, .. } = answer(
        &store,
        &row.id,
        ResponsibilityAction::Adopt,
        None,
        NOW + 4 * DAY,
    ) else {
        panic!("not adopted");
    };
    let fourth = incident("d4", 1, NOW + 5 * DAY);
    let run = WorkflowRun::new(&active, &fourth, RunState::Reserved, NOW + 5 * DAY);
    assert!(store.workflow_reserve_run("p", &run).unwrap());
    // A second delivery of the same failure, in any state: nothing.
    let mut twice = run.clone();
    twice.state = RunState::HandedOff;
    assert!(!store.workflow_reserve_run("p", &twice).unwrap());
    answer(
        &store,
        &row.id,
        ResponsibilityAction::Stop,
        None,
        NOW + 5 * DAY + 1,
    );
    let runs = store.workflow_runs("p");
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, RunState::Cancelled);
    // Stopped: the next failure is not taken, even at the revision it saw.
    let fifth = incident("d5", 1, NOW + 6 * DAY);
    let late = WorkflowRun::new(&active, &fifth, RunState::Reserved, NOW + 6 * DAY);
    assert!(!store.workflow_reserve_run("p", &late).unwrap());
    // Across a restart too.
    let restarted = DoppelStore::new(dir.path());
    assert_eq!(
        restarted.workflow_responsibilities("p")[0].status,
        Status::Stopped
    );
    assert!(!restarted.workflow_reserve_run("p", &late).unwrap());
}

#[test]
fn a_run_changes_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let row = offered(&store);
    let Answered::Done { row: active, .. } = answer(
        &store,
        &row.id,
        ResponsibilityAction::Adopt,
        None,
        NOW + 4 * DAY,
    ) else {
        panic!("not adopted");
    };
    let fourth = incident("d4", 1, NOW + 5 * DAY);
    let run = WorkflowRun::new(&active, &fourth, RunState::Reserved, NOW + 5 * DAY);
    store.workflow_reserve_run("p", &run).unwrap();
    let after = store
        .workflow_update_run("p", &active.id, "d4", NOW + 5 * DAY + 9, |r| {
            r.state = RunState::Started;
            r.item_id = Some("c4".into());
            true
        })
        .unwrap()
        .unwrap();
    assert_eq!(after.state, RunState::Started);
    assert_eq!(after.updated_at_ms, NOW + 5 * DAY + 9);
    assert_eq!(store.workflow_runs("p"), [after]);
    assert!(
        store
            .workflow_update_run("p", &active.id, "zz", NOW, |_| true)
            .unwrap()
            .is_none()
    );
}

#[test]
fn forgetting_reaches_every_example_of_the_workflow() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let row = offered(&store);
    store
        .workflow_record_example("p", &example("d9", NOW + 9 * DAY))
        .unwrap();
    answer(
        &store,
        &row.id,
        ResponsibilityAction::Forget,
        None,
        NOW + 10 * DAY,
    );
    assert!(
        dispositions(&store)
            .iter()
            .all(|(_, d)| *d == Disposition::Forgotten),
        "{:?}",
        dispositions(&store)
    );
    assert_eq!(store.workflow_examples("p").len(), 4);
}

#[test]
fn a_withdrawn_question_frees_what_still_holds() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let row = offered(&store);
    let holding = ["d1".to_string(), "d3".to_string()];
    let after = store
        .workflow_withdraw("p", &row.id, &holding, NOW + 4 * DAY)
        .unwrap()
        .unwrap();
    assert_eq!(after.status, Status::Withdrawn);
    let examples = store.workflow_examples("p");
    let of = |id: &str| examples.iter().find(|e| e.incident_id == id).unwrap();
    assert_eq!(of("d1").disposition, Disposition::Eligible);
    assert_eq!(of("d1").offer_id, None);
    assert_eq!(of("d2").disposition, Disposition::Withdrawn);
    assert_eq!(of("d3").disposition, Disposition::Eligible);
    assert!(
        store
            .workflow_withdraw("p", &row.id, &holding, NOW + 5 * DAY)
            .unwrap()
            .is_none()
    );
}

#[test]
fn the_question_message_is_bound_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    let row = offered(&store);
    assert!(
        !store
            .workflow_set_message("p", &row.id, "other", 4)
            .unwrap()
    );
    assert!(
        store
            .workflow_set_message("p", &row.id, &row.offer_id, 4)
            .unwrap()
    );
    assert!(
        !store
            .workflow_set_message("p", &row.id, &row.offer_id, 5)
            .unwrap()
    );
    let stored = &store.workflow_responsibilities("p")[0];
    assert_eq!(stored.message_seq, Some(4));
    // Binding a message is not a change the owner must see again.
    assert_eq!(stored.revision, row.revision);
}

#[test]
fn reply_choices_stay_in_their_project_and_the_shared_one_is_only_the_choice() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    store
        .update_workflow_state("p", |s| {
            s.reply = ReplyChoice {
                project: Some(ReplyDetail::Detailed),
                forgotten_before_ms: NOW,
            };
            true
        })
        .unwrap();
    assert_eq!(
        store.workflow_state("p").reply.project,
        Some(ReplyDetail::Detailed)
    );
    assert_eq!(store.workflow_state("q"), WorkflowState::default());

    assert_eq!(store.reply_shared(), None);
    store
        .set_reply_shared(Some(ReplyDetail::Concise), NOW)
        .unwrap();
    assert_eq!(
        DoppelStore::new(dir.path()).reply_shared(),
        Some(ReplyDetail::Concise)
    );
    let conn = raw(dir.path());
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('reply_shared') ORDER BY cid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(columns, ["id", "detail", "set_at_ms"]);
    // Nothing but the predefined choices fits, and only one row.
    assert!(
        conn.execute(
            "INSERT INTO reply_shared (id, detail, set_at_ms) VALUES (2, 'concise', 1)",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "UPDATE reply_shared SET detail = 'project p: be brief' WHERE id = 1",
            []
        )
        .is_err()
    );
    // Removed: no copy remains.
    store.set_reply_shared(None, NOW + 1).unwrap();
    assert_eq!(store.reply_shared(), None);
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM reply_shared", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn forgetting_a_project_clears_its_workflow_rows_only() {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    for slug in ["p", "q"] {
        store.workflow_capture_since(slug, NOW).unwrap();
        store
            .workflow_apply_incidents(
                slug,
                &[IncidentChange::Bind(Box::new(incident("d1", 1, NOW)))],
                NOW,
            )
            .unwrap();
        store
            .workflow_record_example(slug, &example("d1", NOW))
            .unwrap();
    }
    store
        .set_reply_shared(Some(ReplyDetail::Concise), NOW)
        .unwrap();
    store.forget("p");
    let conn = raw(dir.path());
    for table in TABLES {
        assert_eq!(count(&conn, table, "p"), 0, "{table}");
    }
    assert_eq!(count(&conn, "workflow_incidents", "q"), 1);
    assert_eq!(count(&conn, "workflow_examples", "q"), 1);
    // The choice for every project is not a project's.
    assert_eq!(store.reply_shared(), Some(ReplyDetail::Concise));
}
