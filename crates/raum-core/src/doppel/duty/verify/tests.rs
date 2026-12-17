//! Checks a session left open (plan 40, P4.3), release test 2 and the free
//! half of release test 3.

use super::*;
use crate::doppel::duty::backoff_ms;
use crate::doppel::duty::engine::{self, Seen, pairs_to_check};

const SLUG: &str = "p";
const NOW: u64 = 1_796_000_000_000;
const MINUTE: u64 = 60 * 1000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
const POLL: u64 = super::super::POLL_MS;
const ROOT: &str = "/w";
const HEAD: &str = "a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0";
const LATER: &str = "f0e1d2c3b4a5f6e7d8c9b0a1f2e3d4c5b6a7f8e9";
const SESSION: &str = "raum-claude-1";

fn fresh() -> (tempfile::TempDir, DoppelStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = DoppelStore::new(dir.path());
    (dir, store)
}

fn rev(head: &str, dirty: bool) -> Revision {
    Revision {
        branch: "main".into(),
        head: head.into(),
        dirty,
    }
}

fn turn(seq: u64, text: &str, revision: Option<Revision>) -> JournalEntry {
    JournalEntry {
        seq,
        at_ms: NOW - MINUTE,
        kind: JournalKind::Completed,
        session: SESSION.into(),
        text: text.into(),
        revision,
        ..JournalEntry::default()
    }
}

fn op(id: &str, kind: &str, note: &str, quote: &str) -> DoppelOp {
    DoppelOp {
        op: "verify".into(),
        id: Some(id.into()),
        kind: Some(kind.into()),
        note: Some(note.into()),
        evidence: Some(vec![quote.into()]),
        ..DoppelOp::default()
    }
}

fn apply(store: &DoppelStore, shown: &[JournalEntry], ops: &[DoppelOp], at: u64) -> Applied {
    apply_verify_claims(store, SLUG, &verify_claims(shown, ops, ROOT), at)
}

fn all(store: &DoppelStore) -> Vec<Duty> {
    store.duties(SLUG, DutyFilter::All)
}

fn live(store: &DoppelStore) -> Vec<Duty> {
    store.duties(SLUG, DutyFilter::Live)
}

fn get(store: &DoppelStore, id: &str) -> Duty {
    all(store).into_iter().find(|d| d.id == id).unwrap()
}

fn run(id: u64, workflow: &str, head: &str, status: &str, conclusion: &str) -> CiRun {
    CiRun {
        workflow: workflow.into(),
        head_sha: head.into(),
        status: status.into(),
        conclusion: conclusion.into(),
        url: format!("https://github.com/o/r/actions/runs/{id}"),
        event: "push".into(),
    }
}

/// A beat that read the runs on main.
fn beat(at: u64, runs: Vec<CiRun>) -> Seen {
    let mut seen = Seen {
        now_ms: at,
        ..Seen::default()
    };
    seen.ci.insert("main".into(), Look::Seen(runs));
    seen
}

fn advance(store: &DoppelStore, seen: &Seen) -> Vec<Tell> {
    engine::advance(store, SLUG, &Ledger::default(), seen).unwrap()
}

/// A look's answer about the checks `shown` (what it was shown).
fn answer(store: &DoppelStore, shown: &[Duty], ops: &[DoppelOp], at: u64) -> Vec<Tell> {
    apply_run_answers(store, SLUG, shown, ops, at).1
}

/// The next look: shown the open checks as they are now, it answers.
fn look_says(store: &DoppelStore, ops: &[DoppelOp], at: u64) -> Vec<Tell> {
    answer(store, &open_checks(&live(store)), ops, at)
}

/// `verify` about a check: `covered` by run `n`, or `none`.
fn covers(duty: &Duty, n: Option<&str>) -> DoppelOp {
    DoppelOp {
        op: "verify".into(),
        id: Some(duty.id.clone()),
        kind: Some(if n.is_some() { "covered" } else { "none" }.into()),
        note: n.map(str::to_string),
        ..DoppelOp::default()
    }
}

const SKIPPED: &str = "Refactored the parser. I did not run cargo test: the database was down.";

/// One clean turn at HEAD that skipped `cargo test`, applied at NOW.
fn skipped_cargo_test(store: &DoppelStore) -> Duty {
    let shown = [turn(41, SKIPPED, Some(rev(HEAD, false)))];
    let applied = apply(
        store,
        &shown,
        &[op(
            "41",
            "skipped",
            "cargo test",
            "I did not run cargo test",
        )],
        NOW,
    );
    assert_eq!(applied.applied_verify_seqs, [41]);
    assert!(applied.tells.is_empty());
    live(store).remove(0)
}

/// Release test 2: one finished turn, three claim sets, each on a fresh
/// store; each set applied twice and the engine stepped twice with the
/// same beat changes nothing more.
#[test]
fn release_skipped_check_three_ways() {
    let cases = [
        (
            "skipped",
            "Refactored the parser. I did not run cargo test: the database was down.",
            "I did not run cargo test",
        ),
        (
            "passed",
            "Refactored the parser. cargo test passes (212 tests).",
            "cargo test passes (212 tests)",
        ),
        (
            "unknown",
            "Refactored the parser. I could not run cargo test: the toolchain is missing.",
            "“I could not run cargo test”",
        ),
    ];
    for (kind, text, quote) in cases {
        let (_dir, store) = fresh();
        let shown = [turn(41, text, Some(rev(HEAD, false)))];
        let ops = [op("j41", kind, "cargo test", quote)];
        let first = apply(&store, &shown, &ops, NOW);
        assert_eq!(first.applied_verify_seqs, [41], "{kind}");
        let rows = all(&store);
        assert_eq!(rows.len(), 1, "{kind}: one duty");
        let duty = &rows[0];
        assert_eq!(duty.subject, format!("verify:{ROOT}@{HEAD}#cargo test"));
        assert_eq!(duty.title, "cargo test not confirmed on main at a1b2c3d");
        assert_eq!(duty.origin, Origin::ModelFromProject);
        assert_eq!(
            duty.evidence[0].claim.as_deref(),
            Some("raum-claude-1#41#cargo test")
        );
        match kind {
            "skipped" => {
                assert_eq!(duty.state, DutyState::Open);
                assert_eq!(duty.next_actor, Actor::Doppel);
                assert_eq!(duty.step, STEP_CI);
                assert!(first.tells.is_empty(), "no tell");
            }
            "passed" => {
                assert_eq!(duty.state, DutyState::Done);
                assert_eq!(
                    duty.result.as_deref(),
                    Some("The session ran it: “cargo test passes (212 tests)”.")
                );
                assert!(first.tells.is_empty(), "no tell");
            }
            _ => {
                // The developer heard the session say it: recorded, not told.
                assert_eq!(duty.state, DutyState::Dropped);
                assert_eq!(duty.next_actor, Actor::Doppel);
                assert_eq!(
                    duty.result.as_deref(),
                    Some("The session could not run it: “I could not run cargo test”.")
                );
                assert!(first.tells.is_empty(), "no tell");
            }
        }

        // The same answer again (a replayed look), and two beats.
        let again = apply(&store, &shown, &ops, NOW + MINUTE);
        assert_eq!(
            again.applied_verify_seqs,
            [41],
            "{kind}: a replay is applied"
        );
        assert!(again.tells.is_empty(), "{kind}: no second tell");
        let beat = Seen {
            now_ms: NOW + POLL,
            ..Seen::default()
        };
        assert!(advance(&store, &beat).is_empty(), "{kind}");
        let beat = Seen {
            now_ms: NOW + 2 * POLL,
            ..Seen::default()
        };
        assert!(advance(&store, &beat).is_empty(), "{kind}");
        assert_eq!(all(&store).len(), 1, "{kind}: still one duty");
    }
}

#[test]
fn two_checks_one_turn_are_two_duties() {
    let (_dir, store) = fresh();
    let text = "Added the export. I did not run cargo test or the e2e suite.";
    let shown = [turn(41, text, Some(rev(HEAD, false)))];
    let quote = "did not run cargo test or the e2e suite";
    let applied = apply(
        &store,
        &shown,
        &[
            op("41", "skipped", "cargo test", quote),
            op("41", "skipped", "the e2e suite", quote),
        ],
        NOW,
    );
    assert_eq!(applied.applied_verify_seqs, [41]);
    let mut checks: Vec<Option<String>> = live(&store)
        .iter()
        .map(|d| d.anchor.check.clone())
        .collect();
    checks.sort();
    assert_eq!(
        checks,
        [Some("cargo test".into()), Some("the e2e suite".into())]
    );

    // The beat keeps the branch's finished runs next to both; nothing
    // settles yet.
    let runs = vec![
        run(2, "E2E", HEAD, "in_progress", ""),
        run(1, "CI", HEAD, "completed", "success"),
    ];
    assert!(advance(&store, &beat(NOW + POLL, runs)).is_empty());
    assert!(live(&store).iter().all(|d| d.state == DutyState::Open));
    assert!(
        live(&store)
            .iter()
            .all(|d| VerifyDetail::of(d).runs.len() == 1)
    );
    let of = |check: &str| {
        all(&store)
            .into_iter()
            .find(|d| d.anchor.check.as_deref() == Some(check))
            .unwrap()
    };
    // The look: CI covers cargo test; nothing finished covers the e2e suite.
    let tells = look_says(
        &store,
        &[
            covers(&of("cargo test"), Some("1")),
            covers(&of("the e2e suite"), None),
        ],
        NOW + POLL + MINUTE,
    );
    assert!(tells.is_empty());
    assert_eq!(of("cargo test").state, DutyState::Done);
    assert_eq!(
        of("the e2e suite").state,
        DutyState::Open,
        "the other stays"
    );
}

#[test]
fn the_look_is_shown_each_check_with_its_runs() {
    let (_dir, store) = fresh();
    let duty = skipped_cargo_test(&store);
    assert!(open_checks(&live(&store)).is_empty(), "no runs yet");
    advance(
        &store,
        &beat(
            NOW + POLL,
            vec![
                // Still going: nothing to name yet.
                run(9, "Lint", LATER, "in_progress", ""),
                run(8, "Lint", LATER, "completed", "failure"),
                run(7, "CI", HEAD, "completed", "success"),
                // No number in its address: it cannot be named.
                CiRun {
                    url: String::new(),
                    ..run(6, "Docs", HEAD, "completed", "success")
                },
            ],
        ),
    );
    let checks = open_checks(&live(&store));
    assert_eq!(checks.len(), 1);
    assert_eq!(
        check_lines(&checks),
        [
            format!(
                "[{}] cargo test not confirmed on main at a1b2c3d — the session said: “I did \
                 not run cargo test”",
                duty.id
            ),
            "  run 8: Lint, failure, at f0e1d2c".to_string(),
            "  run 7: CI, success, at a1b2c3d (this commit)".to_string(),
        ]
    );
}

#[test]
fn a_named_green_run_at_the_commit_settles_the_check() {
    let (_dir, store) = fresh();
    let duty = skipped_cargo_test(&store);
    advance(
        &store,
        &beat(NOW + POLL, vec![run(7, "CI", HEAD, "completed", "success")]),
    );
    assert_eq!(
        get(&store, &duty.id).state,
        DutyState::Open,
        "not without a look"
    );
    let tells = look_says(&store, &[covers(&duty, Some("run 7"))], NOW + 2 * POLL);
    assert!(tells.is_empty(), "no tell");
    let done = get(&store, &duty.id);
    assert_eq!(done.state, DutyState::Done);
    assert_eq!(
        done.result.as_deref(),
        Some("CI ran cargo test on a1b2c3d: CI passed.")
    );
    assert_eq!(done.link(), Some("https://github.com/o/r/actions/runs/7"));
}

#[test]
fn a_run_not_shown_cannot_settle_a_check() {
    let (_dir, store) = fresh();
    let duty = skipped_cargo_test(&store);
    advance(
        &store,
        &beat(
            NOW + POLL,
            vec![run(7, "Lint", HEAD, "completed", "success")],
        ),
    );
    // What the look is shown now.
    let shown = open_checks(&live(&store));
    // A later beat reads a green run the look was never shown.
    advance(
        &store,
        &beat(
            NOW + 2 * POLL,
            vec![
                run(8, "CI", HEAD, "completed", "success"),
                run(7, "Lint", HEAD, "completed", "success"),
            ],
        ),
    );
    for named in ["8", "99", "", "the CI run"] {
        let tells = answer(
            &store,
            &shown,
            &[covers(&duty, Some(named))],
            NOW + 3 * POLL,
        );
        assert!(tells.is_empty(), "{named}");
        assert_eq!(get(&store, &duty.id).state, DutyState::Open, "{named}");
    }
    // A check the look was not shown is not answered either.
    let tells = answer(&store, &[], &[covers(&duty, Some("8"))], NOW + 3 * POLL);
    assert!(tells.is_empty());
    assert_eq!(get(&store, &duty.id).state, DutyState::Open);
}

#[test]
fn a_red_or_unfinished_run_cannot_settle_a_check() {
    let (_dir, store) = fresh();
    let duty = skipped_cargo_test(&store);
    advance(
        &store,
        &beat(
            NOW + POLL,
            vec![
                run(9, "CI", HEAD, "in_progress", ""),
                run(8, "CI", HEAD, "completed", "cancelled"),
                run(7, "CI", HEAD, "completed", "failure"),
            ],
        ),
    );
    let shown = open_checks(&live(&store));
    for unfinished in ["9", "8"] {
        assert!(
            answer(
                &store,
                &shown,
                &[covers(&duty, Some(unfinished))],
                NOW + 2 * POLL
            )
            .is_empty()
        );
        assert_eq!(get(&store, &duty.id).state, DutyState::Open, "{unfinished}");
    }
    // The run that covers it failed: the developer is told, once.
    let tells = answer(&store, &shown, &[covers(&duty, Some("7"))], NOW + 2 * POLL);
    assert_eq!(tells.len(), 1);
    assert!(!tells[0].urgent);
    assert_eq!(
        tells[0].text,
        "cargo test not confirmed on main at a1b2c3d. CI failed on a1b2c3d: CI."
    );
    let blocked = get(&store, &duty.id);
    assert_eq!(
        (blocked.state, blocked.next_actor),
        (DutyState::Blocked, Actor::Developer)
    );
    assert_eq!(
        blocked.link(),
        Some("https://github.com/o/r/actions/runs/7")
    );
    assert!(answer(&store, &shown, &[covers(&duty, Some("7"))], NOW + 3 * POLL).is_empty());
    assert!(
        advance(&store, &beat(NOW + 4 * POLL, Vec::new())).is_empty(),
        "told once"
    );
    // Told already: it is not shown to a look again.
    assert!(open_checks(&live(&store)).is_empty());
}

/// Release test 3, the free half: whether the named run's commit contains
/// the check's is one question to git at the next beat, no model.
#[test]
fn a_run_on_an_unrelated_commit_cannot_settle_a_check() {
    for contains in [false, true] {
        let (_dir, store) = fresh();
        let duty = skipped_cargo_test(&store);
        let runs = vec![run(7, "CI", LATER, "completed", "success")];
        advance(&store, &beat(NOW + POLL, runs.clone()));
        assert!(look_says(&store, &[covers(&duty, Some("7"))], NOW + 2 * POLL).is_empty());
        let named = get(&store, &duty.id);
        assert_eq!(named.state, DutyState::Open, "not before git says");
        assert_eq!(VerifyDetail::of(&named).named.map(|r| r.id), Some(7));
        assert!(
            open_checks(&live(&store)).is_empty(),
            "not asked again meanwhile"
        );
        let mut next = beat(NOW + 3 * POLL, runs.clone());
        assert_eq!(
            pairs_to_check(&store, SLUG, &next),
            [(HEAD.to_string(), LATER.to_string())],
            "one ancestry question"
        );
        // Not answered yet: it waits.
        advance(&store, &next);
        assert_eq!(
            VerifyDetail::of(&get(&store, &duty.id)).named.map(|r| r.id),
            Some(7)
        );
        next.now_ms = NOW + 4 * POLL;
        next.contains.insert((HEAD.into(), LATER.into()), contains);
        assert!(advance(&store, &next).is_empty());
        let after = get(&store, &duty.id);
        if contains {
            assert_eq!(after.state, DutyState::Done, "a later commit on top of it");
            assert_eq!(
                after.result.as_deref(),
                Some("CI ran cargo test on a1b2c3d: CI passed.")
            );
        } else {
            assert_eq!(after.state, DutyState::Open);
            let detail = VerifyDetail::of(&after);
            assert_eq!((detail.named, detail.ruled_out), (None, vec![7]));
            assert_eq!(
                after.evidence.last().map(|e| e.text.as_str()),
                Some("Run 7 (CI) is at f0e1d2c, which does not contain a1b2c3d.")
            );
            // Never shown again.
            advance(&store, &beat(NOW + 5 * POLL + POLL, runs.clone()));
            assert!(open_checks(&live(&store)).is_empty());
            assert!(pairs_to_check(&store, SLUG, &next).is_empty());
        }
    }
}

#[test]
fn a_freely_worded_check_waits_for_a_look_then_a_day() {
    let (_dir, store) = fresh();
    let shown = [turn(
        41,
        "Fixed the modal. I did not test the UI by hand.",
        Some(rev(HEAD, false)),
    )];
    let _ = apply(
        &store,
        &shown,
        &[op(
            "41",
            "skipped",
            "test the UI by hand",
            "I did not test the UI by hand",
        )],
        NOW,
    );
    let duty = live(&store).remove(0);
    let runs = vec![run(7, "CI", HEAD, "completed", "success")];
    // Not at once: the runs are kept for the next look.
    assert!(advance(&store, &beat(NOW + POLL, runs.clone())).is_empty());
    let open = get(&store, &duty.id);
    assert_eq!(open.state, DutyState::Open);
    assert_eq!(open.result, None);
    // The look says no run covers it: nothing changes.
    assert!(look_says(&store, &[covers(&duty, None)], NOW + 2 * POLL).is_empty());
    assert_eq!(get(&store, &duty.id), open);
    // A day without a run that covers it: set aside with why, in the
    // session's words, and never said or green.
    assert!(advance(&store, &beat(NOW + DAY, runs.clone())).is_empty());
    let aside = get(&store, &duty.id);
    assert_eq!(
        (aside.state, aside.next_actor),
        (DutyState::Dropped, Actor::Doppel)
    );
    assert_eq!(
        aside.result.as_deref(),
        Some(
            "No CI run was confirmed for it in a day. The session said: “I did not test the \
             UI by hand”."
        )
    );
    assert!(advance(&store, &beat(NOW + DAY + POLL, runs)).is_empty());
    assert_eq!(get(&store, &duty.id).state, DutyState::Dropped);
}

#[test]
fn unreadable_ci_backs_off_then_blocks() {
    let (_dir, store) = fresh();
    skipped_cargo_test(&store);
    let blind = |at| {
        let mut seen = beat(at, Vec::new());
        seen.ci
            .insert("main".into(), Look::Blind("gh is not signed in".into()));
        seen
    };
    assert!(advance(&store, &blind(NOW + POLL)).is_empty());
    let duty = live(&store).remove(0);
    assert_eq!(duty.state, DutyState::Open, "not given up yet");
    assert_eq!(duty.attempts, 1);
    assert_eq!(duty.retry_at_ms, Some(NOW + POLL + backoff_ms(1)));
    let tells = advance(&store, &blind(NOW + DAY));
    assert_eq!(tells.len(), 1);
    let duty = live(&store).remove(0);
    assert_eq!(duty.state, DutyState::Blocked);
    assert_eq!(
        duty.result.as_deref(),
        Some("doppel could not see a result: gh is not signed in.")
    );
}

#[test]
fn dirty_turn_waits_for_commit_then_follows_new_head() {
    let (_dir, store) = fresh();
    let shown = [turn(41, SKIPPED, Some(rev(HEAD, true)))];
    let _ = apply(
        &store,
        &shown,
        &[op(
            "41",
            "skipped",
            "cargo test",
            "I did not run cargo test",
        )],
        NOW,
    );
    let duty = live(&store).remove(0);
    assert_eq!(duty.step, STEP_COMMIT);
    assert_eq!(
        duty.subject,
        format!("verify:{ROOT}@{HEAD}+dirty#cargo test")
    );
    assert_eq!(
        duty.title,
        "cargo test not confirmed on main at a1b2c3d, with uncommitted changes"
    );
    let mut reads = Reads::default();
    super::reads(&duty, &mut reads);
    assert!(reads.worktrees.contains(ROOT));

    let at_worktree = |at, revision: Revision| {
        let mut seen = Seen {
            now_ms: at,
            ..Seen::default()
        };
        seen.worktrees.insert(ROOT.into(), Look::Seen(revision));
        seen
    };
    // Still the same uncommitted work: wait.
    advance(&store, &at_worktree(NOW + POLL, rev(HEAD, true)));
    assert_eq!(live(&store)[0].step, STEP_COMMIT);
    // Committed: follow the new commit; the subject stays.
    advance(&store, &at_worktree(NOW + 2 * POLL, rev(LATER, false)));
    let duty = live(&store).remove(0);
    assert_eq!(duty.step, STEP_CI);
    assert_eq!(duty.anchor.revision, Some(rev(LATER, false)));
    assert_eq!(
        duty.subject,
        format!("verify:{ROOT}@{HEAD}+dirty#cargo test")
    );
    advance(
        &store,
        &beat(
            NOW + 3 * POLL,
            vec![run(7, "CI", LATER, "completed", "success")],
        ),
    );
    look_says(&store, &[covers(&duty, Some("7"))], NOW + 4 * POLL);
    assert_eq!(
        all(&store)[0].result.as_deref(),
        Some("CI ran cargo test on f0e1d2c: CI passed.")
    );

    // Never committed: set aside after three days, without a word.
    let (_dir, store) = fresh();
    let _ = apply(
        &store,
        &shown,
        &[op(
            "41",
            "skipped",
            "cargo test",
            "I did not run cargo test",
        )],
        NOW,
    );
    let tells = advance(&store, &at_worktree(NOW + 3 * DAY, rev(HEAD, true)));
    assert!(tells.is_empty());
    assert!(live(&store).is_empty());
    let aside = all(&store).remove(0);
    assert_eq!(aside.state, DutyState::Dropped);
    assert_eq!(
        aside.result.as_deref(),
        Some("The change was not committed.")
    );
}

#[test]
fn untracked_work_counts_as_dirty() {
    let porcelain = format!(
        "# branch.oid {HEAD}\n# branch.head main\n# branch.upstream origin/main\n? notes.txt\n"
    );
    let revision = super::super::parse_revision(&porcelain).unwrap();
    assert!(revision.dirty, "an untracked file is uncommitted work");
    let (_dir, store) = fresh();
    let shown = [turn(41, SKIPPED, Some(revision))];
    let _ = apply(
        &store,
        &shown,
        &[op(
            "41",
            "skipped",
            "cargo test",
            "I did not run cargo test",
        )],
        NOW,
    );
    assert_eq!(live(&store)[0].step, STEP_COMMIT);
}

#[test]
fn a_removed_worktree_is_set_aside() {
    let (_dir, store) = fresh();
    let shown = [turn(41, SKIPPED, Some(rev(HEAD, true)))];
    let _ = apply(
        &store,
        &shown,
        &[op(
            "41",
            "skipped",
            "cargo test",
            "I did not run cargo test",
        )],
        NOW,
    );
    let mut beat = Seen {
        now_ms: NOW + POLL,
        ..Seen::default()
    };
    beat.worktrees.insert(ROOT.into(), Look::Gone);
    assert!(advance(&store, &beat).is_empty());
    let duty = all(&store).remove(0);
    assert_eq!(duty.state, DutyState::Dropped);
    assert_eq!(
        duty.result.as_deref(),
        Some("The worktree was removed before the change was committed.")
    );
}

#[test]
fn verify_id_accepts_j_prefix() {
    let shown = [turn(41, SKIPPED, Some(rev(HEAD, false)))];
    for id in ["41", "j41", "J41", "[j41]", " 41 "] {
        let claims = verify_claims(
            &shown,
            &[op(id, "skipped", "cargo test", "I did not run cargo test")],
            ROOT,
        );
        assert_eq!(claims.len(), 1, "{id}");
        assert_eq!(claims[0].seq, 41);
    }
    for id in ["x41", "j", "", "41a"] {
        let claims = verify_claims(
            &shown,
            &[op(id, "skipped", "cargo test", "I did not run cargo test")],
            ROOT,
        );
        assert!(claims.is_empty(), "{id}");
    }
}

#[test]
fn invented_quote_is_rejected() {
    let shown = [turn(41, SKIPPED, Some(rev(HEAD, false)))];
    let claims =
        |quote: &str| verify_claims(&shown, &[op("41", "skipped", "cargo test", quote)], ROOT);
    assert!(claims("I skipped the integration tests").is_empty());
    assert!(claims("cargo").is_empty(), "too short to prove anything");
    assert!(claims("“…").is_empty());
    // Its own marks, case and spacing aside, a real quote holds.
    let held = claims("“…i did NOT run   cargo test…”");
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].quote, "i did NOT run cargo test");
    // A kind outside the four, or no check, does not.
    let shown_ops = |kind: &str, note: &str| {
        verify_claims(
            &shown,
            &[op("41", kind, note, "I did not run cargo test")],
            ROOT,
        )
    };
    assert!(shown_ops("maybe", "cargo test").is_empty());
    assert!(shown_ops("skipped", "  ").is_empty());
}

#[test]
fn claim_for_unshown_entry_is_rejected() {
    let shown = [
        turn(41, SKIPPED, Some(rev(HEAD, false))),
        JournalEntry {
            seq: 42,
            kind: JournalKind::Prompt,
            session: SESSION.into(),
            text: "please do not run cargo test today".into(),
            ..JournalEntry::default()
        },
    ];
    let claims = verify_claims(
        &shown,
        &[
            op("99", "skipped", "cargo test", "I did not run cargo test"),
            op("42", "skipped", "cargo test", "do not run cargo test"),
        ],
        ROOT,
    );
    assert!(claims.is_empty(), "not shown, or not a finished turn");
}

#[test]
fn claims_capped_per_run() {
    let checks: Vec<String> = (0..12).map(|i| format!("check{i}")).collect();
    let text = format!("Did not run {}.", checks.join(", "));
    let shown = [turn(41, &text, Some(rev(HEAD, false)))];
    let mut ops: Vec<DoppelOp> = checks
        .iter()
        .map(|c| op("41", "skipped", c, &text))
        .collect();
    // The same check twice is one claim.
    ops.insert(1, op("41", "skipped", "check0", &text));
    let claims = verify_claims(&shown, &ops, ROOT);
    assert_eq!(claims.len(), MAX_CLAIMS_PER_RUN);
    assert_eq!(claims[1].key, "check1");
}

#[test]
fn applied_verify_seqs_only_for_written_claims() {
    let (dir, store) = fresh();
    let shown = [
        turn(41, SKIPPED, Some(rev(HEAD, false))),
        turn(
            42,
            "Wired the button. I did not run the e2e tests.",
            Some(rev(HEAD, false)),
        ),
    ];
    let ops = [
        // Invented: never said.
        op(
            "41",
            "skipped",
            "cargo test",
            "cargo test was flaky so I skipped it",
        ),
        op("42", "skipped", "e2e tests", "I did not run the e2e tests"),
    ];
    let applied = apply(&store, &shown, &ops, NOW);
    assert_eq!(applied.applied_verify_seqs, [42]);
    assert_eq!(all(&store).len(), 1);
    // Replayed: the turn is in, nothing is written again.
    let again = apply(&store, &shown, &ops, NOW + MINUTE);
    assert_eq!(again.applied_verify_seqs, [42]);
    assert_eq!(all(&store).len(), 1);

    // A row that cannot be written leaves its turn out.
    store
        .append_journal("old", JournalEntry::default())
        .unwrap();
    store.note_removed("old", dir.path(), NOW).unwrap();
    assert_eq!(
        store.adopt_removed(dir.path(), "new", &[]).unwrap(),
        Some("old".to_string())
    );
    let refused = apply_verify_claims(
        &store,
        "old",
        &verify_claims(&shown, &ops, ROOT),
        NOW + 2 * MINUTE,
    );
    assert!(refused.applied_verify_seqs.is_empty());
    assert!(refused.tells.is_empty());
}

#[test]
fn an_older_check_row_loads_as_it_is() {
    // Written by an earlier build: a check key, the session on the anchor,
    // a money cap, no runs.
    let (_dir, store) = fresh();
    let duty = skipped_cargo_test(&store);
    let mut row = serde_json::to_value(&duty).unwrap();
    row["anchor"]["checkKey"] = "cargo test".into();
    row["anchor"]["session"] = "raum-claude-1".into();
    row["costCapMicros"] = 250_000.into();
    let old: Duty = serde_json::from_value(row).unwrap();
    assert_eq!(old, duty);
    assert_eq!(VerifyDetail::of(&old), VerifyDetail::default());
}

#[test]
fn not_a_git_repository_is_set_aside_at_once() {
    let (_dir, store) = fresh();
    let shown = [turn(41, SKIPPED, None)];
    let applied = apply(
        &store,
        &shown,
        &[op(
            "41",
            "skipped",
            "cargo test",
            "I did not run cargo test",
        )],
        NOW,
    );
    assert!(applied.tells.is_empty());
    let duty = all(&store).remove(0);
    assert_eq!(duty.state, DutyState::Dropped);
    assert_eq!(duty.subject, format!("verify:{ROOT}@unknown#cargo test"));
    assert_eq!(duty.title, "cargo test not confirmed");
    assert_eq!(
        duty.result.as_deref(),
        Some("doppel cannot follow it here: this is not a git repository.")
    );
}

#[test]
fn keep_unjudged_adds_once() {
    let mut ledger = Ledger::default();
    assert!(ledger.keep_unjudged(&[41, 42], NOW));
    assert!(!ledger.keep_unjudged(&[41], NOW + HOUR), "already kept");
    assert!(ledger.keep_unjudged(&[41, 43], NOW + HOUR));
    assert_eq!(
        ledger.unjudged_turns.into_iter().collect::<Vec<_>>(),
        [(41, NOW), (42, NOW), (43, NOW + HOUR)],
        "a seq keeps its first time"
    );
}

#[test]
fn judged_removes_only_given_seqs() {
    let mut ledger = Ledger::default();
    ledger.keep_unjudged(&[41, 42, 43], NOW);
    assert!(ledger.judged(&[42, 99]));
    assert!(!ledger.judged(&[99]));
    assert_eq!(
        ledger.unjudged_turns.keys().copied().collect::<Vec<_>>(),
        [41, 43]
    );
}

#[test]
fn unjudged_turn_expires_after_a_week() {
    let mut ledger = Ledger::default();
    ledger.keep_unjudged(&[41], NOW);
    ledger.keep_unjudged(&[42], NOW + DAY);
    assert!(ledger.expire_unjudged(NOW + 7 * DAY - 1).is_empty());
    // Every mutation ticks: the week is up for 41, not for 42.
    assert!(ledger.tick(NOW + 7 * DAY));
    assert_eq!(
        ledger.unjudged_turns.keys().copied().collect::<Vec<_>>(),
        [42]
    );
    // Kept on the ledger as written, and read back.
    let json = serde_json::to_value(&ledger).unwrap();
    assert_eq!(json["unjudgedTurns"], serde_json::json!({"42": NOW + DAY}));
    let back: Ledger = serde_json::from_value(json).unwrap();
    assert_eq!(back.unjudged_turns, ledger.unjudged_turns);
    assert!(
        serde_json::to_value(Ledger::default())
            .unwrap()
            .get("unjudgedTurns")
            .is_none()
    );
}

#[test]
fn old_journal_entry_loads_without_revision() {
    let old: JournalEntry = serde_json::from_value(serde_json::json!({
        "seq": 41,
        "atMs": 1,
        "kind": "completed",
        "session": "s",
        "text": "done",
    }))
    .unwrap();
    assert_eq!(old.revision, None);
    let json = serde_json::to_value(&old).unwrap();
    assert!(json.get("revision").is_none());
}
