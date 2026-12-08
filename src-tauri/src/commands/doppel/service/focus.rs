//! Drafting a focus (plan 30 §3.4): what the developer seems to be working
//! toward, guessed from what raum recorded them typing and their own
//! commits, never from transcripts or from text anyone else wrote. One
//! `HeadlessMode::Digest` run: no tools, an empty directory, the cheap
//! model; recorded as a study, so it counts toward the budget and not
//! toward looks.

use std::path::{Path, PathBuf};
use std::time::Instant;

use raum_core::agent::AgentKind;
use raum_core::config::DoppelConfig;
use raum_core::doppel::situation::{
    DraftStored, EvidenceLine, FOCUS_SYSTEM_PROMPT, Focus, accept_focus_draft, build_focus_prompt,
    focus_evidence,
};
use raum_core::doppel::{
    ActivityKind, DoppelOps, HeadlessMode, HeadlessOutput, Ledger, RunOutcome, RunRecord, RunUsage,
    ThreadRole, default_observer_model, headless_spec, ops_schema,
};
use raum_core::harness::ModelOverride;
use tauri::{AppHandle, Manager, Runtime};
use tracing::{info, warn};

use super::{
    DoppelService, Job, RUN_TIMEOUT, now_ms, resolve_observer_harness, run_by_doppel, watch,
};
use crate::commands::doppel::situation::own_commits;
use crate::state::AppHandleState;

/// What settling a draft's answer left to do outside the ledger.
#[derive(Debug, Default, PartialEq)]
pub(super) struct DraftSettled {
    /// The guess as stored, new or refreshed.
    pub focus: Option<Focus>,
    /// "My guess at …", for a guess with new words, once a day.
    pub guess_line: Option<String>,
}

impl DoppelService {
    /// Draft a focus for `slug` when one is due
    /// (`Situation::focus_draft_due`: no focus the owner set, two lines of
    /// evidence and one newer than the last draft, a day since it, budget
    /// and pace). Returns the guess it stored; says a new one in the chat
    /// at most once a day. Not when doppel is busy with the project.
    pub(crate) async fn draft_focus<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        root: &Path,
        cfg: &DoppelConfig,
    ) -> Option<Focus> {
        let now = now_ms();
        let ledger = self.ledger(slug);
        if !cfg.enabled || ledger.paused {
            return None;
        }
        let fixes: Vec<String> = ledger
            .items
            .iter()
            .filter_map(|i| i.fix_branch.clone())
            .collect();
        // Without git the typed prompts still count.
        let commits = own_commits(root, &fixes, now).await.unwrap_or_default();
        let journal = {
            let _io = self.inner.io.lock();
            self.store.read_journal(slug)
        };
        let lines = focus_evidence(&journal, &commits, |s| run_by_doppel(&ledger, s), now);
        let (project_name, default) = {
            let state: tauri::State<'_, AppHandleState> = app.state();
            let store = state.config_store.lock().ok()?;
            let project = store.effective_project(slug).ok().flatten()?;
            (project.name, project.agent_defaults.default)
        };
        let harness = resolve_observer_harness(cfg, default)?;
        {
            let state: tauri::State<'_, AppHandleState> = app.state();
            let due = ledger.situation.focus_draft_due(
                &lines,
                self.budget_spent(&state, cfg),
                self.pace(&state, cfg, Some(harness)),
                now,
            );
            if !due || self.backing_off(cfg, Some(harness)) {
                return None;
            }
        }
        let offset_min = watch::local_utc_offset() / 60;
        let prompt = build_focus_prompt(&project_name, &lines, now, offset_min)?;
        let model = cfg
            .model_for(harness)
            .cloned()
            .or_else(|| default_observer_model(harness));
        let job = focus_job(harness, model.as_ref(), &prompt, self.run_dir(slug))?;
        if !self
            .inner
            .running
            .lock()
            .is_ok_and(|mut r| r.insert(slug.to_string()))
        {
            return None;
        }
        let activity = self.begin_activity(
            app,
            slug,
            ActivityKind::Studying,
            None,
            Some("thinking about what you are working toward"),
            true,
        );

        let started = Instant::now();
        let (result, usage) = match self.exec(&job, RUN_TIMEOUT).await {
            Ok((stdout, last)) => (
                HeadlessOutput::parse(job.harness, &stdout, last.as_deref()).map(|out| out.ops),
                RunUsage::parse(job.harness, &stdout),
            ),
            Err(e) => (Err(e), RunUsage::default()),
        };
        let record = RunRecord {
            at_ms: now_ms(),
            kind: Some(ActivityKind::Studying),
            // Background upkeep: counts toward spend, never toward looks.
            study: true,
            harness: Some(job.harness),
            model: job.spec.model.clone(),
            duration_ms: started.elapsed().as_millis() as u64,
            cost_usd: usage.cost_usd,
            estimated_cost_usd: usage.estimate(
                job.harness,
                &job.spec.model,
                &super::app_prices(app),
            ),
            input_tokens: usage.input_tokens + usage.cached_tokens,
            output_tokens: usage.output_tokens,
            ..RunRecord::default()
        };
        let (svc, owned) = (self.clone(), slug.to_string());
        let settled = tauri::async_runtime::spawn_blocking(move || {
            let mut settled = DraftSettled::default();
            svc.mutate(&owned, |ledger, now| {
                settled = settle_focus_draft(ledger, result, &lines, record, now, offset_min);
                true
            });
            settled
        })
        .await
        .unwrap_or_default();

        if let Ok(mut r) = self.inner.running.lock() {
            r.remove(slug);
        }
        if let Some(line) = &settled.guess_line {
            self.post(slug, ThreadRole::Event, line, None);
        }
        // Ending the activity tells the frontend, the guess included.
        drop(activity);
        info!(project = %slug, guessed = settled.focus.is_some(), "doppel: focus drafted");
        settled.focus
    }
}

/// The run of a focus draft: a `HeadlessMode::Digest` (no tools at all)
/// in its own empty directory, answering in the shared ops schema.
fn focus_job(
    harness: AgentKind,
    model: Option<&ModelOverride>,
    prompt: &str,
    scratch: PathBuf,
) -> Option<Job> {
    let spec = headless_spec(
        harness,
        HeadlessMode::Digest {
            schema: &ops_schema(),
        },
        model,
        FOCUS_SYSTEM_PROMPT,
        prompt,
        &scratch,
        &scratch,
    )?;
    Some(Job {
        harness,
        spec,
        scratch,
    })
}

/// Fold a draft's answer into the ledger: the draft ran (whatever came of
/// it, a day passes before the next), a valid guess is stored as the
/// situation's rules allow, and the run is recorded as a study.
fn settle_focus_draft(
    ledger: &mut Ledger,
    answer: Result<DoppelOps, String>,
    lines: &[EvidenceLine],
    mut record: RunRecord,
    now: u64,
    offset_min: i32,
) -> DraftSettled {
    let mut settled = DraftSettled::default();
    ledger.situation.last_draft_ms = now;
    match answer {
        Ok(ops) => {
            let stored = accept_focus_draft(&ops, lines, now)
                .map(|draft| ledger.situation.store_focus_draft(draft, now));
            let kept = matches!(stored, Some(DraftStored::New | DraftStored::Refreshed));
            record.outcome = if kept {
                RunOutcome::Changed
            } else {
                RunOutcome::Nothing
            };
            if kept {
                settled.focus.clone_from(&ledger.situation.focus);
            }
            if stored == Some(DraftStored::New) {
                settled.guess_line = ledger.situation.take_guess_line(now, offset_min);
            }
        }
        Err(e) => {
            warn!(error = %e, "doppel: focus draft failed");
            record.outcome = RunOutcome::Failed;
            record.error = Some(e);
        }
    }
    ledger.record_run(record);
    settled
}

#[cfg(test)]
mod tests {
    use raum_core::doppel::harness::HARNESSES;
    use raum_core::doppel::situation::FocusSource;
    use raum_core::doppel::{DoppelOp, JournalEntry, JournalKind, PromptAuthor};

    use super::*;

    const DAY_MS: u64 = 24 * 60 * 60 * 1000;

    #[test]
    fn a_focus_draft_is_a_digest_with_no_tools() {
        let schema = ops_schema();
        let scratch = PathBuf::from("/state/doppel/p/runs/1");
        for h in HARNESSES {
            let kind = h.kind();
            let job = focus_job(kind, None, "EVIDENCE", scratch.clone()).unwrap();
            let digest = headless_spec(
                kind,
                HeadlessMode::Digest { schema: &schema },
                None,
                FOCUS_SYSTEM_PROMPT,
                "EVIDENCE",
                &scratch,
                &scratch,
            )
            .unwrap();
            assert_eq!(job.spec, digest, "{kind:?}");
            assert_eq!(job.spec.cwd, scratch, "{kind:?}: outside the project");
            assert!(!job.spec.reads_repo, "{kind:?}");
            assert_eq!(job.scratch, scratch);
            // Not a look's shape, which may read (OpenCode differs in the
            // agent file it writes, not in its arguments).
            let triage = headless_spec(
                kind,
                HeadlessMode::Triage { schema: &schema },
                None,
                FOCUS_SYSTEM_PROMPT,
                "EVIDENCE",
                &scratch,
                &scratch,
            )
            .unwrap();
            assert_ne!(job.spec, triage, "{kind:?}");
        }
    }

    fn lines(now: u64) -> Vec<EvidenceLine> {
        let typed = |seq: u64, at_ms: u64, text: &str| JournalEntry {
            seq,
            at_ms,
            kind: JournalKind::Prompt,
            session: "s1".into(),
            text: text.into(),
            author: Some(PromptAuthor::Typed),
            ..JournalEntry::default()
        };
        focus_evidence(
            &[
                typed(1, now - 2 * DAY_MS, "Start the CSV importer"),
                typed(2, now - DAY_MS, "Make the importer skip bad rows"),
            ],
            &[],
            |_| false,
            now,
        )
    }

    fn focus_answer(note: &str) -> DoppelOps {
        DoppelOps {
            reply: None,
            ops: vec![DoppelOp {
                op: "focus".into(),
                note: Some(note.into()),
                kind: Some("evolve".into()),
                evidence: Some(vec!["p1".into()]),
                ..DoppelOp::default()
            }],
        }
    }

    #[test]
    fn a_drafted_guess_is_stored_said_once_and_recorded_as_a_study() {
        let now = 1_796_385_600_000; // 4 Dec 2026, 12:00 UTC
        let shown = lines(now);
        let record = || RunRecord {
            at_ms: now,
            kind: Some(ActivityKind::Studying),
            study: true,
            ..RunRecord::default()
        };
        let mut ledger = Ledger::default();
        let first = settle_focus_draft(
            &mut ledger,
            Ok(focus_answer("Get the importer working")),
            &shown,
            record(),
            now,
            0,
        );
        let focus = first.focus.unwrap();
        assert_eq!(focus.set_by, FocusSource::Drafted);
        assert_eq!(
            first.guess_line.as_deref(),
            Some(
                "My guess at what you are working toward: “Get the importer working” (from \
                 what you typed on 3 Dec). Tell me if it is wrong."
            )
        );
        assert_eq!(ledger.situation.last_draft_ms, now);
        let run = ledger.runs.last().unwrap();
        assert!(run.study && run.outcome == RunOutcome::Changed);

        // The same guess the next day: refreshed, not said again.
        let again = settle_focus_draft(
            &mut ledger,
            Ok(focus_answer("Get the importer working")),
            &shown,
            record(),
            now + DAY_MS,
            0,
        );
        assert_eq!(again.focus.map(|f| f.id), Some(focus.id));
        assert_eq!(again.guess_line, None);

        // No ops: nothing new, the guess stays to run out on its own.
        let none = settle_focus_draft(
            &mut ledger,
            Ok(DoppelOps::default()),
            &shown,
            record(),
            now + 2 * DAY_MS,
            0,
        );
        assert_eq!(none, DraftSettled::default());
        assert!(ledger.situation.focus.is_some());
        assert_eq!(ledger.runs.last().unwrap().outcome, RunOutcome::Nothing);

        // A failed run still counts as a draft: retried a day later.
        let failed = settle_focus_draft(
            &mut ledger,
            Err("timed out after 180s".into()),
            &shown,
            record(),
            now + 3 * DAY_MS,
            0,
        );
        assert_eq!(failed, DraftSettled::default());
        assert_eq!(ledger.situation.last_draft_ms, now + 3 * DAY_MS);
        let run = ledger.runs.last().unwrap();
        assert_eq!(run.outcome, RunOutcome::Failed);
        assert_eq!(run.error.as_deref(), Some("timed out after 180s"));
    }
}
