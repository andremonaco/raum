//! A look's `verify` claims wired into the service (plan 40, P4.3): applied
//! inside the look's own ledger mutation, never from a failed look, and the
//! finished turns three failed looks skipped kept for the next one.

use std::collections::BTreeMap;

use raum_core::doppel::duty::Revision;
use raum_core::doppel::{
    DoppelOp, DutyFilter, DutyKind, DutyState, HeadlessOutput, RunUsage, build_prompt,
};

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

/// Journal one finished turn that skipped `cargo test`; returns its seq.
fn finished_turn(svc: &DoppelService) -> u64 {
    svc.store()
        .append_journal(
            SLUG,
            JournalEntry {
                at_ms: 1,
                kind: JournalKind::Completed,
                session: "raum-claude-1".into(),
                text: "Moved the parser. I did not run cargo test.".into(),
                revision: Some(Revision {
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

/// A look over what the journal holds after the ledger's cursor.
fn look(svc: &DoppelService, ops: Vec<DoppelOp>) -> Applying {
    let ledger = svc.ledger(SLUG);
    let journal = svc.store().journal_since(SLUG, ledger.journal_cursor);
    Applying {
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
        verify: Verifying::new(svc.store(), SLUG, ROOT, &ledger, &journal).with_ops(ops),
    }
}

fn skipped(id: String) -> DoppelOp {
    DoppelOp {
        op: "verify".into(),
        id: Some(id),
        kind: Some("skipped".into()),
        note: Some("cargo test".into()),
        evidence: Some(vec!["I did not run cargo test".into()]),
        ..DoppelOp::default()
    }
}

fn answered(ops: Vec<DoppelOp>) -> Result<HeadlessOutput, String> {
    Ok(HeadlessOutput {
        ops: DoppelOps {
            ops,
            ..DoppelOps::default()
        },
        usage: RunUsage::default(),
    })
}

/// Run `applying` the way a background look does: inside `mutate`.
fn apply(
    svc: &DoppelService,
    applying: &Applying,
    result: &Result<HeadlessOutput, String>,
) -> Outcome {
    let mut outcome = Outcome::default();
    svc.mutate(SLUG, |ledger, now| {
        outcome = applying
            .apply(ledger, now, SLUG, result, RunRecord::default())
            .0;
        true
    });
    outcome
}

#[test]
fn take_verify_ops_leaves_the_rest() {
    let mut ops = DoppelOps {
        dispositions: Default::default(),
        reply: None,
        ops: vec![
            DoppelOp {
                op: "add".into(),
                ..DoppelOp::default()
            },
            skipped("1".into()),
            DoppelOp {
                op: " Verify ".into(),
                ..DoppelOp::default()
            },
        ],
    };
    let taken = verify::take_verify_ops(&mut ops);
    assert_eq!(taken.len(), 2);
    assert_eq!(ops.ops.len(), 1);
    assert_eq!(ops.ops[0].op, "add");
}

#[test]
fn unjudged_turns_survive_cursor_skip() {
    let (_dir, svc) = service();
    let seq = finished_turn(&svc);
    let failed: Result<HeadlessOutput, String> = Err("timed out".into());
    // Two failed looks: the cursor stays, nothing is kept.
    for _ in 0..2 {
        apply(&svc, &look(&svc, Vec::new()), &failed);
        let ledger = svc.ledger(SLUG);
        assert_eq!(ledger.journal_cursor, 0);
        assert!(ledger.unjudged_turns.is_empty());
    }
    // The third moves the cursor past the turn, and keeps it.
    apply(&svc, &look(&svc, Vec::new()), &failed);
    let ledger = svc.ledger(SLUG);
    assert_eq!(ledger.journal_cursor, seq);
    assert!(ledger.unjudged_turns.contains_key(&seq));

    // The next look is shown it, ahead of the (empty) new entries.
    let next = look(&svc, vec![skipped(format!("j{seq}"))]);
    assert_eq!(next.verify.unjudged.len(), 1);
    let follows = raum_core::doppel::prompt::Follows {
        unjudged: &next.verify.unjudged,
        owed: &[],
        checks: &[],
    };
    let prompt = build_prompt(&ObserverContext {
        project_name: "p",
        project_root: ROOT,
        ledger: &ledger,
        sessions: &[],
        journal: &[],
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
        follows,
        cfg: None,
    });
    assert!(
        prompt.contains(&format!(
            "[j{seq}] just now (earlier, not judged yet) — session raum-claude-1 (on main at \
             a1b2c3d)"
        )),
        "{prompt}"
    );

    // It says the turn skipped a check: the duty opens, the turn is judged.
    let mut report = None;
    svc.mutate(SLUG, |ledger, now| {
        report = next
            .apply(
                ledger,
                now,
                SLUG,
                &answered(Vec::new()),
                RunRecord::default(),
            )
            .1;
        true
    });
    assert!(report.is_some(), "the look succeeded");
    let duties = svc.store().duties(SLUG, DutyFilter::Live);
    assert_eq!(duties.len(), 1);
    assert_eq!(duties[0].kind, DutyKind::Verify);
    assert_eq!(duties[0].anchor.worktree.as_deref(), Some(ROOT));
    assert!(svc.ledger(SLUG).unjudged_turns.is_empty());
}

#[test]
fn claims_applied_inside_the_look_mutation() {
    let (_dir, svc) = service();
    let seq = finished_turn(&svc);
    // A failed look applies no claim, whatever its ops were meant to be.
    let failing = look(&svc, vec![skipped(seq.to_string())]);
    apply(&svc, &failing, &Err("bad json".into()));
    assert!(svc.store().duties(SLUG, DutyFilter::All).is_empty());

    let mut seen_inside: Option<usize> = None;
    let applying = look(&svc, vec![skipped(seq.to_string())]);
    svc.mutate(SLUG, |ledger, now| {
        let (_, report) = applying.apply(
            ledger,
            now,
            SLUG,
            &answered(Vec::new()),
            RunRecord::default(),
        );
        assert!(report.is_some());
        // Inside the same closure the duty is already written, so what
        // comes after (plan 20's decisions) can read it.
        seen_inside = Some(svc.store().duties(SLUG, DutyFilter::Live).len());
        true
    });
    assert_eq!(seen_inside, Some(1));
    let ledger = svc.ledger(SLUG);
    assert_eq!(ledger.journal_cursor, seq, "the ledger change is there too");
    assert_eq!(ledger.runs.len(), 2);
    let duty = &svc.store().duties(SLUG, DutyFilter::Live)[0];
    assert_eq!(duty.state, DutyState::Open);
    assert_eq!(duty.title, "cargo test not confirmed on main at a1b2c3d");
}

#[test]
fn a_claim_left_failing_is_told_after_the_mutation() {
    let (_dir, svc) = service();
    let seq = finished_turn(&svc);
    let applying = look(
        &svc,
        vec![DoppelOp {
            kind: Some("unknown".into()),
            ..skipped(seq.to_string())
        }],
    );
    let outcome = apply(&svc, &applying, &answered(Vec::new()));
    assert_eq!(outcome.tells.len(), 1);
    assert!(!outcome.tells[0].urgent);
    // Nothing was posted inside the mutation; the run posts it after.
    assert!(svc.thread(SLUG, 10).is_empty());
    svc.post_tell(SLUG, &outcome.tells[0]);
    let posted = svc.thread(SLUG, 10);
    assert_eq!(posted.len(), 1);
    assert_eq!(
        posted[0].duty_id.as_deref(),
        Some(outcome.tells[0].duty_id.as_str())
    );
}

#[test]
fn a_look_names_the_run_that_covers_a_check_and_code_settles_it() {
    use raum_core::doppel::duty::engine::{self, CiRun, Look, Seen};
    let (_dir, svc) = service();
    let seq = finished_turn(&svc);
    apply(
        &svc,
        &look(&svc, vec![skipped(seq.to_string())]),
        &answered(Vec::new()),
    );
    let duty = svc.store().duties(SLUG, DutyFilter::Live).remove(0);
    // The beat keeps the branch's runs next to it, with `gh` alone.
    let mut seen = Seen {
        now_ms: now_ms(),
        ..Seen::default()
    };
    seen.ci.insert(
        "main".into(),
        Look::Seen(vec![CiRun {
            workflow: "CI".into(),
            head_sha: HEAD.into(),
            status: "completed".into(),
            conclusion: "success".into(),
            url: "https://github.com/o/r/actions/runs/7".into(),
            event: "push".into(),
        }]),
    );
    engine::advance(svc.store(), SLUG, &svc.ledger(SLUG), &seen).unwrap();
    // The next look is shown the check with its run, and names it.
    let naming = look(
        &svc,
        vec![DoppelOp {
            op: "verify".into(),
            id: Some(duty.id.clone()),
            kind: Some("covered".into()),
            note: Some("7".into()),
            ..DoppelOp::default()
        }],
    );
    assert_eq!(
        naming.verify.check_lines[1],
        "  run 7: CI, success, at a1b2c3d (this commit)"
    );
    let outcome = apply(&svc, &naming, &answered(Vec::new()));
    assert!(outcome.tells.is_empty());
    let done = svc
        .store()
        .duties(SLUG, DutyFilter::All)
        .into_iter()
        .find(|d| d.id == duty.id)
        .unwrap();
    assert_eq!(done.state, DutyState::Done);
    assert_eq!(
        done.result.as_deref(),
        Some("CI ran cargo test on a1b2c3d: CI passed.")
    );
}
