//! A look's inputs wired into the service (plan 20, P2.4): the schema is
//! built from the look's own inputs, an answer need not name each of them,
//! a failed look holds the cursor, and a finished turn followed on a claim
//! is judged only once the claim holds.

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

fn answer(ops: Vec<DoppelOp>) -> Result<DoppelOps, String> {
    Ok(DoppelOps {
        ops,
        ..DoppelOps::default()
    })
}

/// A look whose harness gave no usable answer.
fn failed() -> Result<DoppelOps, String> {
    Err("the harness gave no answer".into())
}

/// One look over what the journal holds after the cursor, as `run_turn`
/// runs it: the inputs `plan` derives, the answer taken by
/// `take_look_answer`, then applied inside the ledger mutation. Returns the
/// ledger's report, `None` when the look failed.
fn run_look(
    svc: &DoppelService,
    answer: Result<DoppelOps, String>,
) -> Option<raum_core::doppel::ApplyReport> {
    let ledger = svc.ledger(SLUG);
    let journal = svc.store().journal_since(SLUG, ledger.journal_cursor);
    let verifying = Verifying::new(svc.store(), SLUG, ROOT, &ledger, &journal);
    let inputs = look_inputs(&verifying.unjudged, &journal, &[], &ledger);
    let (mut verify_ops, mut followed) = (Vec::new(), Vec::new());
    let result = answer.map(|ops| {
        let taken = take_look_answer(
            HeadlessOutput {
                ops,
                usage: RunUsage::default(),
            },
            &inputs,
            &raum_core::config::Config::default(),
            None,
            SLUG,
        );
        verify_ops = taken.verify_ops;
        followed = taken.followed;
        taken.out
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
    assert_eq!(strings(&request.schema["required"]), ["ops"]);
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
    // An op may list only the journal ids.
    let item = &request.schema["properties"]["ops"]["items"]["properties"];
    assert_eq!(
        strings(&item["inputs"]["items"]["enum"]),
        ["j1", "j3", "j4"]
    );
    assert!(!strings(&item["op"]["enum"]).contains(&"escalate".to_string()));

    // Research allowed: `escalate` is offered.
    let mut c = ctx(&ledger, &[], &journal);
    c.may_research = true;
    let request = look_request(&c);
    let item = &request.schema["properties"]["ops"]["items"]["properties"];
    assert!(strings(&item["op"]["enum"]).contains(&"escalate".to_string()));

    // Nothing to decide: no input, and still only `ops`.
    let empty = Ledger::default();
    let request = look_request(&ctx(&empty, &[], &[]));
    assert!(request.inputs.is_empty());
    assert_eq!(strings(&request.schema["required"]), ["ops"]);
}

#[test]
fn a_look_that_names_one_input_is_applied_and_moves_the_cursor() {
    let (_dir, svc) = service();
    append(&svc, JournalKind::Prompt, "move the parser");
    let turn = finished_turn(&svc);
    // Nothing is said about the prompt: the card is still applied.
    let report = run_look(&svc, answer(vec![add_for(&format!("j{turn}"))])).expect("applied");
    assert_eq!(report.added, 1);
    let ledger = svc.ledger(SLUG);
    assert_eq!(ledger.journal_cursor, turn);
    assert_eq!(ledger.items.len(), 1);
    assert!(ledger.unjudged_turns.is_empty());
}

#[test]
fn a_failed_look_three_times_in_a_row_keeps_its_finished_turns() {
    let (_dir, svc) = service();
    let seq = finished_turn(&svc);
    for _ in 0..2 {
        assert!(run_look(&svc, failed()).is_none());
        let ledger = svc.ledger(SLUG);
        assert_eq!(ledger.journal_cursor, 0);
        assert!(ledger.unjudged_turns.is_empty());
    }
    // The third failure moves the cursor past the turn and keeps it.
    assert!(run_look(&svc, failed()).is_none());
    let ledger = svc.ledger(SLUG);
    assert_eq!(ledger.journal_cursor, seq);
    assert!(ledger.unjudged_turns.contains_key(&seq));

    // The next look is shown it: an input, marked earlier.
    let journal = svc.store().journal_since(SLUG, ledger.journal_cursor);
    let verifying = Verifying::new(svc.store(), SLUG, ROOT, &ledger, &journal);
    let mut c = ctx(&ledger, &[], &journal);
    c.follows.unjudged = &verifying.unjudged;
    let request = look_request(&c);
    assert_eq!(request.inputs.len(), 1);
    assert!(request.inputs[0].unjudged);
    assert_eq!(
        strings(
            &request.schema["properties"]["ops"]["items"]["properties"]["inputs"]["items"]["enum"]
        ),
        [format!("j{seq}")]
    );
    // A look that answers, even with nothing, judges it.
    run_look(&svc, answer(Vec::new())).expect("applied");
    assert!(svc.ledger(SLUG).unjudged_turns.is_empty());
}

#[test]
fn a_turn_followed_on_a_claim_that_holds_is_judged() {
    let (_dir, svc) = service();
    append(&svc, JournalKind::Completed, "All tests pass.");
    let turn = finished_turn(&svc);
    // The claim's quote is in the turn's message.
    run_look(
        &svc,
        answer(vec![verify_op(
            turn,
            "I did not run cargo test",
            "cargo test",
        )]),
    )
    .expect("applied");
    let ledger = svc.ledger(SLUG);
    assert!(ledger.unjudged_turns.is_empty(), "both judged");
    assert_eq!(ledger.journal_cursor, turn);
    assert_eq!(svc.store().duties(SLUG, DutyFilter::Live).len(), 1);
}

#[test]
fn an_unproven_claim_keeps_the_turn_unjudged() {
    let (_dir, svc) = service();
    append(&svc, JournalKind::Completed, "All tests pass.");
    let turn = finished_turn(&svc);
    // A claim that names no check opens nothing: the turn is not followed.
    run_look(
        &svc,
        answer(vec![verify_op(turn, "I did not run cargo test", "  ")]),
    )
    .expect("the answer is applied");
    let ledger = svc.ledger(SLUG);
    assert_eq!(ledger.journal_cursor, turn, "the look succeeded");
    assert!(svc.store().duties(SLUG, DutyFilter::All).is_empty());
    // Only the turn no op named was judged.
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
        answer(vec![verify_op(
            turn,
            "cargo test was skipped on purpose",
            "cargo test",
        )]),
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
        answer(vec![verify_op(
            turn,
            "I did not run cargo test",
            "cargo test",
        )]),
    )
    .expect("applied");
    assert!(svc.ledger(SLUG).unjudged_turns.is_empty());
    assert_eq!(svc.store().duties(SLUG, DutyFilter::Live).len(), 1);
}

#[test]
fn a_look_is_not_shown_a_report_a_duty_already_follows() {
    use raum_core::doppel::duty::maintain::{AlertRow, batch};
    let (_dir, svc) = service();
    let fact = |watch: &str, key: &str, text: &str| JournalEntry {
        kind: JournalKind::Fact,
        session: watch.to_string(),
        key: Some(key.to_string()),
        text: text.to_string(),
        ..JournalEntry::default()
    };
    let mut journal = vec![
        fact(
            "security_alerts",
            "security_alerts:176",
            "critical severity vulnerability in `handlebars`",
        ),
        fact(
            "security_alerts",
            "security_alerts:lower",
            "92 further open dependency alert(s) of lower severity",
        ),
        fact("ci", "ci:Test", "workflow `Test` is failing on `main`"),
        JournalEntry {
            kind: JournalKind::Prompt,
            text: "bump handlebars".to_string(),
            ..JournalEntry::default()
        },
    ];
    let alert = AlertRow {
        number: 176,
        severity: "critical".into(),
        package: "handlebars".into(),
        patched: "4.7.10".into(),
        state: "open".into(),
        ..AlertRow::default()
    };
    let members = batch::collect(&[], &[alert], |_| false, |_| false, 1);
    let new = batch::opens(members, 1).unwrap();
    svc.store().open_duty(SLUG, new, 1).unwrap();
    let following = svc
        .store()
        .duties(SLUG, raum_core::doppel::DutyFilter::Live);
    super::leave_followed_out(&mut journal, &following);
    let keys: Vec<_> = journal.iter().map(|e| e.key.as_deref()).collect();
    assert_eq!(
        keys,
        [Some("security_alerts:lower"), Some("ci:Test"), None],
        "the followed alert is the duty's; the rest still reaches the look"
    );
}
