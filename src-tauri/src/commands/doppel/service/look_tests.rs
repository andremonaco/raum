//! A look's decisions wired into the service (plan 20, P2.4): the schema
//! is built from the look's own inputs, an answer that leaves one out or
//! contradicts its ops is refused whole and the failure path holds the
//! cursor, and a finished turn is judged only once what was decided about
//! it holds.

use std::collections::BTreeMap;

use raum_core::doppel::duty::Revision;
use raum_core::doppel::look::look_inputs;
use raum_core::doppel::{DoppelItem, DoppelOp, DutyFilter, RunUsage};

use super::verify::Verifying;
use super::*;

const SLUG: &str = "p";
const ROOT: &str = "/w";
const HEAD: &str = "a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0";

fn service() -> (tempfile::TempDir, DoppelService) {
    let dir = tempfile::tempdir().unwrap();
    let svc = DoppelService::with_root(dir.path());
    (dir, svc)
}

fn append(svc: &DoppelService, kind: JournalKind, text: &str) -> u64 {
    svc.store()
        .append_journal(
            SLUG,
            JournalEntry {
                at_ms: 1,
                kind,
                session: "raum-claude-1".into(),
                text: text.into(),
                revision: (kind == JournalKind::Completed).then(|| Revision {
                    branch: "main".into(),
                    head: HEAD.into(),
                    dirty: false,
                }),
                ..JournalEntry::default()
            },
        )
        .unwrap()
        .seq
}

/// A finished turn that skipped `cargo test`.
fn finished_turn(svc: &DoppelService) -> u64 {
    append(
        svc,
        JournalKind::Completed,
        "Moved the parser. I did not run cargo test.",
    )
}

fn decided(pairs: &[(String, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(id, d)| (id.clone(), (*d).to_string()))
        .collect()
}

fn add_for(input: &str) -> DoppelOp {
    DoppelOp {
        op: "add".into(),
        title: Some("Run cargo test on the parser move".into()),
        why: Some("The turn moved the parser and did not run the tests.".into()),
        kind: Some("loose_end".into()),
        evidence: Some(vec!["I did not run cargo test.".into()]),
        prompt: Some("Run cargo test and fix what fails.".into()),
        inputs: Some(vec![input.into()]),
        ..DoppelOp::default()
    }
}

fn verify_op(seq: u64, quote: &str, note: &str) -> DoppelOp {
    DoppelOp {
        op: "verify".into(),
        id: Some(format!("j{seq}")),
        kind: Some("skipped".into()),
        note: Some(note.into()),
        evidence: Some(vec![quote.into()]),
        ..DoppelOp::default()
    }
}

fn answer(dispositions: BTreeMap<String, String>, ops: Vec<DoppelOp>) -> Result<DoppelOps, String> {
    Ok(DoppelOps {
        dispositions,
        ops,
        ..DoppelOps::default()
    })
}

/// One look over what the journal holds after the cursor, as `run_turn`
/// runs it: the inputs `plan` derives (a duty already follows the turns in
/// `followed_by`, as plan 60 will say), the answer taken by
/// `take_look_answer`, then applied inside the ledger mutation. Returns the
/// ledger's report, `None` when the look failed.
fn run_look(
    svc: &DoppelService,
    followed_by: &[u64],
    answer: Result<DoppelOps, String>,
) -> Option<raum_core::doppel::ApplyReport> {
    let ledger = svc.ledger(SLUG);
    let journal = svc.store().journal_since(SLUG, ledger.journal_cursor);
    let verifying = Verifying::new(svc.store(), SLUG, ROOT, &ledger, &journal);
    let mut inputs = look_inputs(&verifying.unjudged, &journal, &[], &ledger);
    for input in &mut inputs {
        if input.seq.is_some_and(|s| followed_by.contains(&s)) {
            input.followed_by = Some("d1".into());
        }
    }
    let (mut verify_ops, mut followed) = (Vec::new(), Vec::new());
    let result = answer.and_then(|ops| {
        let taken = take_look_answer(
            HeadlessOutput {
                ops,
                usage: RunUsage::default(),
            },
            &inputs,
            false,
            &raum_core::config::Config::default(),
            None,
            SLUG,
        )?;
        verify_ops = taken.verify_ops;
        followed = taken.followed;
        Ok(taken.out)
    });
    let applying = Applying {
        max_open: 10,
        observe_auto: false,
        outside_input: false,
        live_sessions: Vec::new(),
        cursor: journal.last().map_or(ledger.journal_cursor, |e| e.seq),
        outside_from: 0,
        skipped_facts: Vec::new(),
        stages: BTreeMap::new(),
        selection: None,
        elective: false,
        shown: Vec::new(),
        verify: verifying.with_ops(verify_ops).with_followed(followed),
    };
    let mut report = None;
    svc.mutate(SLUG, |ledger, now| {
        report = applying
            .apply(ledger, now, SLUG, &result, RunRecord::default())
            .1;
        true
    });
    report
}

fn ctx<'a>(
    ledger: &'a Ledger,
    sessions: &'a [ActiveSession],
    journal: &'a [JournalEntry],
) -> ObserverContext<'a> {
    ObserverContext {
        project_name: "p",
        project_root: ROOT,
        ledger,
        sessions,
        journal,
        urgent_journal: &[],
        git: "",
        max_open: 10,
        can_read_repo: false,
        global_instructions: &[],
        repo_instructions: &[],
        thread: &[],
        may_research: false,
        may_fix: false,
        on_its_own: &[],
        now_ms: 0,
        playbook: "",
        texts_approved: false,
        selection: None,
        situation: &[],
        understanding: &[],
        cfg: None,
        follows: raum_core::doppel::prompt::Follows::default(),
    }
}

fn strings(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_look_gets_a_schema_with_its_own_input_ids() {
    let entry = |seq, kind, text: &str| JournalEntry {
        seq,
        kind,
        session: "raum-claude-1".into(),
        text: text.into(),
        ..JournalEntry::default()
    };
    let journal = [
        entry(1, JournalKind::Prompt, "make the pay tests pass"),
        entry(2, JournalKind::UserMessage, "how are the deploys?"),
        entry(3, JournalKind::Completed, "The pay tests still fail."),
        JournalEntry {
            key: Some("ci:main".into()),
            session: "ci".into(),
            ..entry(4, JournalKind::Fact, "CI failed on main")
        },
    ];
    let ledger = Ledger {
        items: vec![
            DoppelItem {
                id: "ab12cd".into(),
                title: "Make the pay tests pass".into(),
                status: ItemStatus::Landed,
                ..DoppelItem::default()
            },
            DoppelItem {
                id: "ef34ab".into(),
                title: "Pin the toolchain".into(),
                ..DoppelItem::default()
            },
        ],
        ..Ledger::default()
    };
    let request = look_request(&ctx(&ledger, &[], &journal));
    let ids = ["j1", "j3", "j4", "c_ab12cd"];
    let decisions = &request.schema["properties"]["dispositions"];
    assert_eq!(strings(&decisions["required"]), ids);
    assert_eq!(
        request
            .inputs
            .iter()
            .map(|i| i.id.as_str())
            .collect::<Vec<_>>(),
        ids
    );
    // The ids the prompt lists, in its order.
    let listed: Vec<&str> = request
        .prompt
        .lines()
        .filter_map(|l| l.strip_prefix('[')?.split_once("] ").map(|(id, _)| id))
        .collect();
    assert_eq!(listed, ids, "{}", request.prompt);
    // Each with its own values; an op may list only the journal ids.
    assert_eq!(
        strings(&decisions["properties"]["c_ab12cd"]["enum"]),
        ["verified", "not_done", "cannot_tell"]
    );
    assert!(!strings(&decisions["properties"]["j1"]["enum"]).contains(&"covered".to_string()));
    let item = &request.schema["properties"]["ops"]["items"]["properties"];
    assert_eq!(
        strings(&item["inputs"]["items"]["enum"]),
        ["j1", "j3", "j4"]
    );
    assert!(!strings(&item["op"]["enum"]).contains(&"escalate".to_string()));

    // A session working now: `covered` is offered; research allowed:
    // `escalate` is.
    let sessions = [ActiveSession {
        id: "raum-claude-2".into(),
        harness: AgentKind::ClaudeCode,
        worktree: None,
        state: "working".into(),
        last_prompt: None,
        covered: true,
    }];
    let mut c = ctx(&ledger, &sessions, &journal);
    c.may_research = true;
    let request = look_request(&c);
    assert!(request.any_working);
    let decisions = &request.schema["properties"]["dispositions"];
    assert!(strings(&decisions["properties"]["j1"]["enum"]).contains(&"covered".to_string()));
    let item = &request.schema["properties"]["ops"]["items"]["properties"];
    assert!(strings(&item["op"]["enum"]).contains(&"escalate".to_string()));

    // Nothing to decide: no decisions in the schema at all.
    let empty = Ledger::default();
    let request = look_request(&ctx(&empty, &[], &[]));
    assert!(request.inputs.is_empty());
    assert!(request.schema["properties"].get("dispositions").is_none());
    assert_eq!(strings(&request.schema["required"]), ["ops"]);
}

#[test]
fn a_look_that_skips_an_input_applies_nothing_and_keeps_the_cursor() {
    let (_dir, svc) = service();
    let asked = append(&svc, JournalKind::Prompt, "move the parser");
    let turn = finished_turn(&svc);
    let card = format!("j{turn}");
    // The prompt is left out: nothing of the answer is applied.
    let report = run_look(
        &svc,
        &[],
        answer(decided(&[(card.clone(), "new_card")]), vec![add_for(&card)]),
    );
    assert!(report.is_none(), "the look failed");
    let ledger = svc.ledger(SLUG);
    assert!(ledger.items.is_empty());
    assert_eq!(ledger.journal_cursor, 0);
    let run = ledger.runs.last().unwrap();
    assert_eq!(run.outcome, RunOutcome::Failed);
    assert_eq!(
        run.error.as_deref(),
        Some(format!("The look's answer was refused: left out decisions for j{asked}.").as_str())
    );
    // A card decided without the add it promises: refused too.
    let report = run_look(
        &svc,
        &[],
        answer(
            decided(&[(format!("j{asked}"), "no_work"), (card.clone(), "new_card")]),
            Vec::new(),
        ),
    );
    assert!(report.is_none());
    assert_eq!(svc.ledger(SLUG).journal_cursor, 0);

    // The same entries, every one decided: applied, and the cursor moves.
    let report = run_look(
        &svc,
        &[],
        answer(
            decided(&[(format!("j{asked}"), "no_work"), (card.clone(), "new_card")]),
            vec![add_for(&card)],
        ),
    )
    .expect("applied");
    assert_eq!(report.added, 1);
    let ledger = svc.ledger(SLUG);
    assert_eq!(ledger.journal_cursor, turn);
    assert_eq!(ledger.items.len(), 1);
}

#[test]
fn a_refused_look_three_times_in_a_row_keeps_its_finished_turns() {
    let (_dir, svc) = service();
    let seq = finished_turn(&svc);
    for _ in 0..2 {
        assert!(run_look(&svc, &[], answer(BTreeMap::new(), Vec::new())).is_none());
        let ledger = svc.ledger(SLUG);
        assert_eq!(ledger.journal_cursor, 0);
        assert!(ledger.unjudged_turns.is_empty());
    }
    // The third refusal moves the cursor past the turn and keeps it.
    assert!(run_look(&svc, &[], answer(BTreeMap::new(), Vec::new())).is_none());
    let ledger = svc.ledger(SLUG);
    assert_eq!(ledger.journal_cursor, seq);
    assert!(ledger.unjudged_turns.contains_key(&seq));

    // The next look must decide it: it is an input, marked earlier.
    let journal = svc.store().journal_since(SLUG, ledger.journal_cursor);
    let verifying = Verifying::new(svc.store(), SLUG, ROOT, &ledger, &journal);
    let mut c = ctx(&ledger, &[], &journal);
    c.follows.unjudged = &verifying.unjudged;
    let request = look_request(&c);
    assert_eq!(request.inputs.len(), 1);
    assert!(request.inputs[0].unjudged);
    assert_eq!(
        strings(&request.schema["properties"]["dispositions"]["required"]),
        [format!("j{seq}")]
    );
    // Decided, it is judged.
    run_look(
        &svc,
        &[],
        answer(decided(&[(format!("j{seq}"), "no_work")]), Vec::new()),
    )
    .expect("applied");
    assert!(svc.ledger(SLUG).unjudged_turns.is_empty());
}

#[test]
fn only_accepted_decisions_are_judged() {
    let (_dir, svc) = service();
    let done = append(&svc, JournalKind::Completed, "All tests pass.");
    let turn = finished_turn(&svc);
    // `followed` rests on a claim whose quote is in the turn's message.
    run_look(
        &svc,
        &[],
        answer(
            decided(&[
                (format!("j{done}"), "done"),
                (format!("j{turn}"), "followed"),
            ]),
            vec![verify_op(turn, "I did not run cargo test", "cargo test")],
        ),
    )
    .expect("applied");
    let ledger = svc.ledger(SLUG);
    assert!(ledger.unjudged_turns.is_empty(), "both judged");
    assert_eq!(ledger.journal_cursor, turn);
    assert_eq!(svc.store().duties(SLUG, DutyFilter::Live).len(), 1);
}

#[test]
fn an_unproven_followed_keeps_the_turn_unjudged() {
    let (_dir, svc) = service();
    let done = append(&svc, JournalKind::Completed, "All tests pass.");
    let turn = finished_turn(&svc);
    // A claim that names no check opens nothing: the turn is not followed.
    run_look(
        &svc,
        &[],
        answer(
            decided(&[
                (format!("j{done}"), "done"),
                (format!("j{turn}"), "followed"),
            ]),
            vec![verify_op(turn, "I did not run cargo test", "  ")],
        ),
    )
    .expect("the answer is applied");
    let ledger = svc.ledger(SLUG);
    assert_eq!(ledger.journal_cursor, turn, "the look succeeded");
    assert!(svc.store().duties(SLUG, DutyFilter::All).is_empty());
    // Only the turn decided `done` was judged.
    assert_eq!(
        ledger.unjudged_turns.keys().copied().collect::<Vec<_>>(),
        [turn]
    );
}

#[test]
fn followed_without_a_duty_or_an_applied_claim_stays_pending() {
    let (_dir, svc) = service();
    let turn = finished_turn(&svc);
    // The quote is not in the turn's final message: the claim is dropped.
    run_look(
        &svc,
        &[],
        answer(
            decided(&[(format!("j{turn}"), "followed")]),
            vec![verify_op(
                turn,
                "cargo test was skipped on purpose",
                "cargo test",
            )],
        ),
    )
    .expect("applied");
    let ledger = svc.ledger(SLUG);
    assert!(svc.store().duties(SLUG, DutyFilter::All).is_empty());
    assert!(ledger.unjudged_turns.contains_key(&turn));
    // The next look is shown the turn again, as earlier and not judged.
    let journal = svc.store().journal_since(SLUG, ledger.journal_cursor);
    let verifying = Verifying::new(svc.store(), SLUG, ROOT, &ledger, &journal);
    let mut c = ctx(&ledger, &[], &journal);
    c.follows.unjudged = &verifying.unjudged;
    let request = look_request(&c);
    assert!(
        request
            .prompt
            .contains(&format!("[j{turn}] just now (earlier, not judged yet)")),
        "{}",
        request.prompt
    );
    // A claim that holds this time settles it.
    run_look(
        &svc,
        &[],
        answer(
            decided(&[(format!("j{turn}"), "followed")]),
            vec![verify_op(turn, "I did not run cargo test", "cargo test")],
        ),
    )
    .expect("applied");
    assert!(svc.ledger(SLUG).unjudged_turns.is_empty());
    assert_eq!(svc.store().duties(SLUG, DutyFilter::Live).len(), 1);
}

#[test]
fn followed_with_a_live_duty_resolves_the_turn() {
    let (_dir, svc) = service();
    let turn = finished_turn(&svc);
    // A duty already follows the turn: no claim is needed, and it is
    // judged.
    run_look(
        &svc,
        &[turn],
        answer(decided(&[(format!("j{turn}"), "followed")]), Vec::new()),
    )
    .expect("applied");
    let ledger = svc.ledger(SLUG);
    assert!(ledger.unjudged_turns.is_empty());
    assert_eq!(ledger.journal_cursor, turn);
    // Without the duty, the same answer is refused: nothing follows it.
    let (_dir, svc) = service();
    let turn = finished_turn(&svc);
    assert!(
        run_look(
            &svc,
            &[],
            answer(decided(&[(format!("j{turn}"), "followed")]), Vec::new()),
        )
        .is_none()
    );
}
