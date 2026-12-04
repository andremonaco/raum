//! Checks a session left open (plan 40, P4.3), release test 2 and the free
//! half of release test 3.

use super::*;
use crate::doppel::duty::engine::{self, Seen, pairs_to_check};
use crate::doppel::duty::{Budget, SpendGate, backoff_ms, spend_gate};
use crate::doppel::tempo::Pace;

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

const CI_YML: &str = "name: CI\non: [push]\njobs:\n  test:\n    runs-on: ubuntu-latest\n    \
steps:\n      - uses: actions/checkout@v4\n      - name: Tests\n        run: cargo test --workspace\n";
const LINT_YML: &str =
    "name: Lint\njobs:\n  clippy:\n    steps:\n      - run: cargo clippy -- -D warnings\n";
const E2E_YML: &str = "name: E2E\njobs:\n  e2e:\n    steps:\n      - run: |\n          bun \
install\n          bun run test:e2e\n";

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

fn files(which: &[(&str, &str)]) -> Vec<(String, String)> {
    which
        .iter()
        .map(|(p, t)| ((*p).to_string(), (*t).to_string()))
        .collect()
}

fn run(workflow: &str, head: &str, status: &str, conclusion: &str) -> CiRun {
    CiRun {
        workflow: workflow.into(),
        head_sha: head.into(),
        status: status.into(),
        conclusion: conclusion.into(),
        url: format!("https://github.com/o/r/actions/runs/{workflow}-{conclusion}"),
        event: "push".into(),
    }
}

/// A beat that read the workflows at `head` and the runs on main.
fn ci_seen(at: u64, head: &str, workflows: &[(&str, &str)], runs: Vec<CiRun>) -> Seen {
    let mut seen = Seen {
        now_ms: at,
        ..Seen::default()
    };
    seen.workflows
        .insert(head.into(), Look::Seen(files(workflows)));
    seen.ci.insert("main".into(), Look::Seen(runs));
    seen
}

fn advance(store: &DoppelStore, seen: &Seen) -> Vec<Tell> {
    engine::advance(store, SLUG, &Ledger::default(), seen).unwrap()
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
                assert_eq!(duty.state, DutyState::Blocked);
                assert_eq!(duty.next_actor, Actor::Developer);
                assert_eq!(first.tells.len(), 1);
                assert!(!first.tells[0].urgent);
                assert_eq!(
                    first.tells[0].text,
                    "cargo test not confirmed on main at a1b2c3d. The session could not run \
                     it: “I could not run cargo test”."
                );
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
    let mut keys: Vec<Option<String>> = live(&store)
        .iter()
        .map(|d| d.anchor.check_key.clone())
        .collect();
    keys.sort();
    assert_eq!(keys, [Some("cargo test".into()), Some("e2e".into())]);

    let beat = ci_seen(
        NOW + POLL,
        HEAD,
        &[
            (".github/workflows/ci.yml", CI_YML),
            (".github/workflows/e2e.yml", E2E_YML),
        ],
        vec![
            run("E2E", HEAD, "in_progress", ""),
            run("CI", HEAD, "completed", "success"),
        ],
    );
    assert!(advance(&store, &beat).is_empty());
    let rows = all(&store);
    let of = |key: &str| {
        rows.iter()
            .find(|d| d.anchor.check_key.as_deref() == Some(key))
            .unwrap()
    };
    assert_eq!(
        of("cargo test").state,
        DutyState::Done,
        "green cargo test settles one"
    );
    assert_eq!(of("e2e").state, DutyState::Waiting, "the other stays");
    assert_eq!(of("e2e").next_actor, Actor::Outside);
}

#[test]
fn known_workflow_settles() {
    let (_dir, store) = fresh();
    let duty = skipped_cargo_test(&store);
    let beat = ci_seen(
        NOW + POLL,
        HEAD,
        &[(".github/workflows/ci.yml", CI_YML)],
        vec![run("CI", HEAD, "completed", "success")],
    );
    assert!(advance(&store, &beat).is_empty(), "no tell");
    let done = all(&store).remove(0);
    assert_eq!(done.id, duty.id);
    assert_eq!(done.state, DutyState::Done);
    assert_eq!(
        done.result.as_deref(),
        Some("CI ran cargo test on a1b2c3d: CI passed.")
    );
    assert_eq!(
        done.link(),
        Some("https://github.com/o/r/actions/runs/CI-success")
    );
}

#[test]
fn unrelated_green_workflow_does_not_settle() {
    let (_dir, store) = fresh();
    skipped_cargo_test(&store);
    let beat = ci_seen(
        NOW + POLL,
        HEAD,
        &[
            (".github/workflows/ci.yml", CI_YML),
            (".github/workflows/lint.yml", LINT_YML),
        ],
        vec![run("Lint", HEAD, "completed", "success")],
    );
    assert!(advance(&store, &beat).is_empty());
    let duty = live(&store).remove(0);
    assert_eq!(duty.state, DutyState::Open, "still waiting for CI");
    assert!(duty.result.is_none());
}

#[test]
fn no_known_workflow_blocks() {
    let (_dir, store) = fresh();
    let shown = [turn(
        41,
        "Fixed the modal. I did not run e2e.",
        Some(rev(HEAD, false)),
    )];
    let _ = apply(
        &store,
        &shown,
        &[op("41", "skipped", "e2e", "I did not run e2e.")],
        NOW,
    );
    let beat = ci_seen(
        NOW + POLL,
        HEAD,
        &[
            (".github/workflows/ci.yml", CI_YML),
            (".github/workflows/lint.yml", LINT_YML),
        ],
        Vec::new(),
    );
    let tells = advance(&store, &beat);
    let duty = live(&store).remove(0);
    assert_eq!(duty.state, DutyState::Blocked);
    assert_eq!(duty.next_actor, Actor::Developer);
    assert_eq!(
        duty.result.as_deref(),
        Some("No CI workflow is known to run e2e.")
    );
    assert_eq!(tells.len(), 1);
    assert_eq!(
        tells[0].text,
        "e2e not confirmed on main at a1b2c3d. No CI workflow is known to run e2e."
    );
}

#[test]
fn known_workflow_red_blocks_and_tells_once() {
    let (_dir, store) = fresh();
    skipped_cargo_test(&store);
    let red = |at| {
        ci_seen(
            at,
            HEAD,
            &[(".github/workflows/ci.yml", CI_YML)],
            vec![run("CI", HEAD, "completed", "failure")],
        )
    };
    let tells = advance(&store, &red(NOW + POLL));
    assert_eq!(tells.len(), 1);
    assert!(!tells[0].urgent);
    let duty = live(&store).remove(0);
    assert_eq!(duty.state, DutyState::Blocked);
    assert_eq!(duty.result.as_deref(), Some("CI failed on a1b2c3d: CI."));
    assert_eq!(
        duty.link(),
        Some("https://github.com/o/r/actions/runs/CI-failure")
    );
    assert!(
        advance(&store, &red(NOW + 2 * POLL)).is_empty(),
        "told once"
    );
    assert!(
        advance(&store, &red(NOW + 3 * POLL)).is_empty(),
        "told once"
    );
    // Fixed later: a green run at a commit that includes it settles it.
    let mut green = ci_seen(
        NOW + 4 * POLL,
        HEAD,
        &[(".github/workflows/ci.yml", CI_YML)],
        vec![
            run("CI", LATER, "completed", "success"),
            run("CI", HEAD, "completed", "failure"),
        ],
    );
    green.contains.insert((HEAD.into(), LATER.into()), true);
    assert!(advance(&store, &green).is_empty());
    assert_eq!(all(&store)[0].state, DutyState::Done);
}

#[test]
fn skipped_check_follows_descendant_run() {
    let (_dir, store) = fresh();
    skipped_cargo_test(&store);
    let runs = vec![run("CI", LATER, "completed", "success")];
    let mut beat = ci_seen(
        NOW + POLL,
        HEAD,
        &[(".github/workflows/ci.yml", CI_YML)],
        runs.clone(),
    );
    assert_eq!(
        pairs_to_check(&store, SLUG, &beat.ci),
        [(HEAD.to_string(), LATER.to_string())],
        "the run's commit is asked about"
    );
    // Not known to include it: nothing settles.
    advance(&store, &beat);
    assert_eq!(live(&store)[0].state, DutyState::Open);
    // A later commit on top of it: settled.
    beat.now_ms = NOW + 2 * POLL;
    beat.contains.insert((HEAD.into(), LATER.into()), true);
    advance(&store, &beat);
    let done = all(&store).remove(0);
    assert_eq!(done.state, DutyState::Done);
    assert_eq!(
        done.result.as_deref(),
        Some("CI ran cargo test on a1b2c3d: CI passed.")
    );
    // One that does not include it does not count.
    let (_dir, store) = fresh();
    skipped_cargo_test(&store);
    let mut beat = ci_seen(
        NOW + POLL,
        HEAD,
        &[(".github/workflows/ci.yml", CI_YML)],
        runs,
    );
    beat.contains.insert((HEAD.into(), LATER.into()), false);
    advance(&store, &beat);
    assert_eq!(live(&store)[0].state, DutyState::Open);
}

#[test]
fn no_run_in_a_day_is_a_recorded_blocker() {
    let (_dir, store) = fresh();
    skipped_cargo_test(&store);
    let quiet = |at| {
        ci_seen(
            at,
            HEAD,
            &[(".github/workflows/ci.yml", CI_YML)],
            Vec::new(),
        )
    };
    assert!(advance(&store, &quiet(NOW + POLL)).is_empty());
    assert_eq!(live(&store)[0].state, DutyState::Open);
    let tells = advance(&store, &quiet(NOW + DAY));
    assert_eq!(tells.len(), 1);
    let duty = live(&store).remove(0);
    assert_eq!(duty.state, DutyState::Blocked);
    assert_eq!(
        duty.result.as_deref(),
        Some("No run of CI for a1b2c3d in a day.")
    );
    assert!(
        duty.evidence
            .iter()
            .any(|e| e.text == "No run of CI for a1b2c3d in a day."),
        "recorded"
    );
}

#[test]
fn unreadable_ci_backs_off_then_blocks() {
    let (_dir, store) = fresh();
    skipped_cargo_test(&store);
    let blind = |at| {
        let mut seen = ci_seen(
            at,
            HEAD,
            &[(".github/workflows/ci.yml", CI_YML)],
            Vec::new(),
        );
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
    let beat = ci_seen(
        NOW + 3 * POLL,
        LATER,
        &[(".github/workflows/ci.yml", CI_YML)],
        vec![run("CI", LATER, "completed", "success")],
    );
    advance(&store, &beat);
    assert_eq!(
        all(&store)[0].result.as_deref(),
        Some("CI ran cargo test on f0e1d2c: CI passed.")
    );

    // Never committed: on the developer after three days.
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
    assert_eq!(tells.len(), 1);
    assert_eq!(
        live(&store)[0].result.as_deref(),
        Some("The change is still not committed.")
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
fn removed_worktree_blocks() {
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
    let tells = advance(&store, &beat);
    assert_eq!(tells.len(), 1);
    let duty = live(&store).remove(0);
    assert_eq!(duty.state, DutyState::Blocked);
    assert_eq!(
        duty.result.as_deref(),
        Some("The worktree was removed before the change was committed.")
    );
}

#[test]
fn later_receipt_for_same_check_settles() {
    let (_dir, store) = fresh();
    let duty = skipped_cargo_test(&store);
    // A later session in the same worktree ran it, on a commit on top.
    let later = [turn(
        52,
        "Rebased and ran cargo test: all 212 pass.",
        Some(rev(LATER, false)),
    )];
    let applied = apply(
        &store,
        &later,
        &[op(
            "52",
            "passed",
            "cargo test",
            "ran cargo test: all 212 pass",
        )],
        NOW + MINUTE,
    );
    assert_eq!(applied.applied_verify_seqs, [52]);
    assert_eq!(
        pairs_to_check(&store, SLUG, &std::collections::BTreeMap::new()),
        [(HEAD.to_string(), LATER.to_string())],
        "the receipt's commit is asked about"
    );
    // Not known to include it yet: nothing.
    advance(
        &store,
        &Seen {
            now_ms: NOW + POLL,
            ..Seen::default()
        },
    );
    assert!(live(&store).iter().any(|d| d.id == duty.id));
    let mut beat = Seen {
        now_ms: NOW + 2 * POLL,
        ..Seen::default()
    };
    beat.contains.insert((HEAD.into(), LATER.into()), true);
    assert!(advance(&store, &beat).is_empty());
    let settled = all(&store).into_iter().find(|d| d.id == duty.id).unwrap();
    assert_eq!(settled.state, DutyState::Done);
    assert_eq!(
        settled.result.as_deref(),
        Some("A later session ran it: “ran cargo test: all 212 pass”.")
    );
}

#[test]
fn receipt_for_other_check_does_not_settle() {
    let (_dir, store) = fresh();
    let duty = skipped_cargo_test(&store);
    let later = [turn(
        52,
        "Ran bun run lint, all clean.",
        Some(rev(HEAD, false)),
    )];
    let _ = apply(
        &store,
        &later,
        &[op(
            "52",
            "passed",
            "bun run lint",
            "Ran bun run lint, all clean",
        )],
        NOW + MINUTE,
    );
    advance(
        &store,
        &Seen {
            now_ms: NOW + POLL,
            ..Seen::default()
        },
    );
    assert!(
        live(&store).iter().any(|d| d.id == duty.id),
        "a receipt for another check settles nothing"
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
    assert_eq!(claims[1].check_key, "check1");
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

/// Release test 3, the free half: with the budget spent, a check is still
/// settled from the CI the beat recorded. Following up costs nothing, so the
/// gate lets every free step through and the engine never asks it.
#[test]
fn budget_spent_still_settles_check_from_recorded_ci() {
    let (_dir, store) = fresh();
    let duty = skipped_cargo_test(&store);
    let spent = Budget {
        spent: true,
        pace: Pace::Spent,
        frees_at_ms: None,
    };
    assert_eq!(spend_gate(&duty, None, spent, NOW), SpendGate::Go);
    let beat = ci_seen(
        NOW + POLL,
        HEAD,
        &[(".github/workflows/ci.yml", CI_YML)],
        vec![run("CI", HEAD, "completed", "success")],
    );
    advance(&store, &beat);
    assert_eq!(all(&store)[0].state, DutyState::Done);
}

#[test]
fn not_a_git_repository_is_on_the_developer_at_once() {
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
    assert_eq!(applied.tells.len(), 1);
    let duty = live(&store).remove(0);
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
