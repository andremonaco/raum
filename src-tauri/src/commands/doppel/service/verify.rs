//! Where a look meets the checks finished turns left open (plan 40, P4.3):
//! the revision a turn ended at, the finished turns a run is shown (the
//! ones earlier looks never judged first), the checks it is shown with
//! their CI runs, the `verify` ops of its answer applied to the duties
//! inside the look's own ledger mutation, and the turns a third failed
//! look in a row read, kept for the next one.

use std::path::PathBuf;

use raum_core::config::TrackedSession;
use raum_core::doppel::duty::verify::{
    Applied, apply_run_answers, apply_verify_claims, check_lines, open_checks, verify_claims,
};
use raum_core::doppel::duty::{DutyKind, Revision, owed_lines, parse_revision};
use raum_core::doppel::{
    DoppelOp, DoppelOps, DoppelStore, Duty, DutyFilter, JournalEntry, JournalKind, Ledger,
    MAX_JOURNAL_ENTRIES,
};
use tauri::{AppHandle, Manager, Runtime};
use tracing::info;

use super::git;
use crate::state::AppHandleState;

/// Take the `verify` ops out of a run's answer: they open duties, and the
/// ledger would count them as refused.
pub(super) fn take_verify_ops(ops: &mut DoppelOps) -> Vec<DoppelOp> {
    raum_core::doppel::duty::verify::take_verify_ops(&mut ops.ops)
}

/// The branch and head a finished turn left, and whether it left
/// uncommitted work (untracked files count): read in the directory its
/// final message is read from. `None` outside git or before a first commit.
pub(super) fn turn_revision<R: Runtime>(
    app: &AppHandle<R>,
    slug: &str,
    session: &TrackedSession,
) -> Option<Revision> {
    let cwd = match &session.worktree_id {
        Some(path) if !path.is_empty() => PathBuf::from(path),
        _ => {
            let state: tauri::State<'_, AppHandleState> = app.state();
            let store = state.config_store.lock().ok()?;
            store.read_project(slug).ok()??.root_path
        }
    };
    parse_revision(&git(
        &cwd,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
        ],
    ))
}

/// The lines of what is owed a run is shown: every live duty in a chat
/// turn; the checks and fixes doppel follows in a look.
pub(super) fn owed(store: &DoppelStore, slug: &str, chat: bool, now: u64) -> Vec<String> {
    let live: Vec<_> = store
        .duties(slug, DutyFilter::Live)
        .into_iter()
        .filter(|d| chat || matches!(d.kind, DutyKind::Verify | DutyKind::Fix))
        .collect();
    owed_lines(&live, now)
}

/// The finished turns one run is shown, and its `verify` ops once it
/// answered.
#[derive(Debug, Default)]
pub(super) struct Verifying {
    store: Option<DoppelStore>,
    /// Where a turn without a worktree ran.
    root: String,
    /// Turns earlier looks read but never judged, oldest first, shown
    /// before the new entries.
    pub(super) unjudged: Vec<JournalEntry>,
    /// Every finished turn the run is shown: those, then the new ones.
    completed: Vec<JournalEntry>,
    /// The checks it is shown with their runs, as they were then.
    checks: Vec<Duty>,
    /// Their lines in the prompt.
    pub(super) check_lines: Vec<String>,
    /// Kept turns the journal no longer has.
    gone: Vec<u64>,
    ops: Vec<DoppelOp>,
    /// Turns the answer decided `followed` on the strength of these ops
    /// alone (`look::followed_on_a_claim`).
    followed: Vec<u64>,
}

impl Verifying {
    /// What a run built over `journal` (its window of new entries) is
    /// shown.
    pub(super) fn new(
        store: &DoppelStore,
        slug: &str,
        root: &str,
        ledger: &Ledger,
        journal: &[JournalEntry],
    ) -> Self {
        let kept: Vec<u64> = ledger
            .unjudged_turns
            .keys()
            .copied()
            .filter(|seq| !journal.iter().any(|e| e.seq == *seq))
            .collect();
        let found = store.journal_entries(slug, &kept);
        let gone: Vec<u64> = kept
            .iter()
            .copied()
            .filter(|seq| {
                !found
                    .iter()
                    .any(|e| e.seq == *seq && e.kind == JournalKind::Completed)
            })
            .collect();
        let mut unjudged: Vec<JournalEntry> = found
            .into_iter()
            .filter(|e| e.kind == JournalKind::Completed)
            .collect();
        // What is not shown now stays kept for a later look.
        unjudged.truncate(MAX_JOURNAL_ENTRIES);
        let completed = unjudged
            .iter()
            .chain(journal.iter().filter(|e| e.kind == JournalKind::Completed))
            .cloned()
            .collect();
        let checks = open_checks(&store.duties(slug, DutyFilter::Live));
        Self {
            store: Some(store.clone()),
            root: root.to_string(),
            unjudged,
            completed,
            check_lines: check_lines(&checks),
            checks,
            gone,
            ops: Vec::new(),
            followed: Vec::new(),
        }
    }

    /// The run's `verify` ops ([`take_verify_ops`]).
    pub(super) fn with_ops(mut self, ops: Vec<DoppelOp>) -> Self {
        self.ops = ops;
        self
    }

    /// The turns its answer decided `followed` on a claim alone.
    pub(super) fn with_followed(mut self, seqs: Vec<u64>) -> Self {
        self.followed = seqs;
        self
    }

    /// The run answered: open or settle a duty for each claim that holds,
    /// take what it said about the runs of the checks it was shown, then
    /// forget the turns it was shown (and those the journal no longer has).
    /// A turn decided `followed` whose claims all failed to hold or be
    /// written is not judged: it is kept, and the next look is shown it
    /// again (plan 20 §3.5). Called inside the look's ledger mutation,
    /// before its other ops.
    pub(super) fn judge(&self, ledger: &mut Ledger, slug: &str, now: u64) -> Applied {
        let applied = match &self.store {
            Some(store) if !self.ops.is_empty() => {
                let claims = verify_claims(&self.completed, &self.ops, &self.root);
                let mut applied = apply_verify_claims(store, slug, &claims, now);
                let (answered, tells) =
                    apply_run_answers(store, slug, &self.checks, &self.ops, now);
                applied.tells.extend(tells);
                if claims.len() + answered < self.ops.len() {
                    info!(
                        project = slug,
                        dropped = self.ops.len() - claims.len() - answered,
                        "doppel: verify ops that did not hold"
                    );
                }
                applied
            }
            _ => Applied::default(),
        };
        self.forget_gone(ledger, slug);
        let pending: Vec<u64> = self
            .followed
            .iter()
            .copied()
            .filter(|seq| !applied.applied_verify_seqs.contains(seq))
            .collect();
        let judged: Vec<u64> = self
            .completed
            .iter()
            .map(|e| e.seq)
            .filter(|seq| !pending.contains(seq))
            .collect();
        ledger.judged(&judged);
        if ledger.keep_unjudged(&pending, now) {
            info!(
                project = slug,
                turns = ?pending,
                "doppel: turns decided followed without an applied claim kept for the next look"
            );
        }
        applied
    }

    /// The third failed look in a row: keep the finished turns it read
    /// before the cursor moves past them.
    pub(super) fn keep(&self, ledger: &mut Ledger, slug: &str, now: u64) {
        let seqs: Vec<u64> = self.completed.iter().map(|e| e.seq).collect();
        if ledger.keep_unjudged(&seqs, now) {
            info!(project = slug, turns = ?seqs, "doppel: finished turns kept for the next look");
        }
        self.forget_gone(ledger, slug);
    }

    fn forget_gone(&self, ledger: &mut Ledger, slug: &str) {
        if ledger.judged(&self.gone) {
            info!(
                project = slug,
                turns = ?self.gone,
                "doppel: kept finished turns are no longer in the journal; dropped"
            );
        }
    }
}
