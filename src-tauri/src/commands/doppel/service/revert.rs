//! Undoing what doppel merged by itself. The developer's Undo on a merge
//! line opens GitHub's own revert of each merge on it, and doppel merges
//! that revert once its checks pass on the commit GitHub made. A revert
//! anyone else made is noticed on the default branch. Either way doppel
//! stops merging that kind of work in the project: from then on it stops
//! at the pull request (the project's stage goes from Merge to Handle),
//! and says so on the same job.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use raum_core::config::{Level, WorkStage};
use raum_core::doppel::duty::maintain::Checks;
use raum_core::doppel::tally::DAY_MS;
use raum_core::doppel::{
    DoppelItem, Ledger, MergedPr, Revert, RevertPr, RevertState, ThreadMessage, ThreadRole,
    redact_text,
};
use tauri::{AppHandle, Manager, Runtime};
use tracing::{info, warn};

use super::{DoppelService, emit_changed, now_ms, set_project_stage_in, watch};
use crate::commands::doppel::publish::{REVERT_LOOKBACK_MS, reverts};
use crate::commands::github::DependabotMergeOutcome;
use crate::state::AppHandleState;

/// How often a project's default branch is read for reverts.
const REVERT_CHECK_GAP_MS: u64 = 15 * 60 * 1000;

/// When each project's default branch was last read for reverts.
static REVERTS_CHECKED: LazyLock<Mutex<HashMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// What to do with the revert pull request doppel opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RevertStep {
    Wait,
    Merge,
    /// Merged, by doppel or anyone.
    Done,
    /// The developer's now, and why.
    Yours(&'static str),
}

/// What the revert pull request `opened` asks for, as GitHub has it now:
/// `state` (`OPEN`, `MERGED`, `CLOSED`), its `head` and `checks`.
pub(super) fn revert_step(
    opened: &RevertPr,
    opened_ms: u64,
    state: &str,
    head: &str,
    checks: Checks,
    now_ms: u64,
) -> RevertStep {
    own_pr_step(&opened.head_sha, opened_ms, state, head, checks, now_ms)
}

/// What a pull request doppel opened asks for (a revert, a group of
/// updates), as GitHub has it now: `state` (`OPEN`, `MERGED`, `CLOSED`),
/// its `head` against `expected` (the commit doppel knows it at) and its
/// `checks`.
pub(super) fn own_pr_step(
    expected: &str,
    opened_ms: u64,
    state: &str,
    head: &str,
    checks: Checks,
    now_ms: u64,
) -> RevertStep {
    match state {
        "MERGED" => return RevertStep::Done,
        "CLOSED" => return RevertStep::Yours("was closed"),
        _ => {}
    }
    if head != expected {
        return RevertStep::Yours("was changed by someone else");
    }
    match checks {
        Checks::Green => RevertStep::Merge,
        Checks::Red => RevertStep::Yours("fails its checks"),
        Checks::None if now_ms.saturating_sub(opened_ms) > DAY_MS => {
            RevertStep::Yours("ran no checks in a day")
        }
        Checks::None | Checks::Pending => RevertStep::Wait,
    }
}

/// The revert of merge `url` waits to be merged at `head`: doppel opened
/// it on the developer's Undo, it is open, and GitHub has it at the
/// commit it made for it.
pub(super) fn revert_waits(ledger: &Ledger, url: &str, head: &str) -> bool {
    !head.is_empty()
        && ledger.merged.iter().any(|m| {
            m.url == url
                && m.reverted
                    .as_ref()
                    .and_then(|r| r.pr.as_ref())
                    .is_some_and(|pr| pr.state == RevertState::Open && pr.head_sha == head)
        })
}

/// The merges doppel made by itself in the last week that commit messages
/// `commits` (message, time) revert, from after each merge.
pub(super) fn reverted_among(
    ledger: &Ledger,
    commits: &[(String, u64)],
    now_ms: u64,
) -> Vec<MergedPr> {
    ledger
        .merged
        .iter()
        .filter(|m| m.reverted.is_none() && now_ms.saturating_sub(m.at_ms) <= REVERT_LOOKBACK_MS)
        .filter(|m| {
            commits
                .iter()
                .any(|(message, at)| *at >= m.at_ms && reverts(message, m.number, &m.title))
        })
        .cloned()
        .collect()
}

/// The stage of the work a merge landed: its fix's, or maintenance for a
/// Dependabot update. `None` for a fix whose card is gone.
fn stage_of(ledger: &Ledger, m: &MergedPr) -> Option<WorkStage> {
    if !m.fix {
        return Some(WorkStage::Maintain);
    }
    ledger
        .items
        .iter()
        .find(|i| i.pr.as_ref().is_some_and(|pr| pr.url == m.url))
        .map(DoppelItem::work_stage)
}

/// What doppel says when it stops merging `stage`'s work in a project.
fn pulled_back_line(stage: WorkStage) -> String {
    format!(
        "I no longer merge {} in this project: I stop at the pull request.",
        stage.work()
    )
}

impl DoppelService {
    /// The developer's Undo on line `seq`: open the revert of each merge it
    /// told that is not reverted yet, and stop merging that work in the
    /// project. Only ever called from a click.
    pub async fn undo_merges<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        seq: u64,
    ) -> Result<(), String> {
        let root = {
            let state = app.state::<AppHandleState>();
            let store = state.config_store.lock().map_err(|e| e.to_string())?;
            store
                .read_project(slug)
                .ok()
                .flatten()
                .map(|p| p.root_path)
                .ok_or("unknown project")?
        };
        let ledger = self.ledger(slug);
        let undo: Vec<MergedPr> = ledger.undoable_on_line(seq).into_iter().cloned().collect();
        if undo.is_empty() {
            return Err("Nothing on this line is left to undo.".to_string());
        }
        let mut failed = None;
        let mut stages = Vec::new();
        for m in undo {
            let still = || {
                self.ledger(slug)
                    .undoable_on_line(seq)
                    .iter()
                    .any(|u| u.url == m.url)
            };
            match crate::commands::github::open_revert(&root, m.number, &m.url, still).await {
                Ok(Some(opened)) => {
                    info!(
                        project = slug,
                        pr = m.number,
                        revert = opened.number,
                        "doppel: opened a revert"
                    );
                    let pr = RevertPr {
                        number: opened.number,
                        url: redact_text(&opened.url),
                        head_sha: opened.head_sha,
                        state: RevertState::Open,
                    };
                    self.mutate(slug, |ledger, now| {
                        ledger.note_reverted(
                            m.number,
                            &m.url,
                            Revert {
                                at_ms: now,
                                pr: Some(pr.clone()),
                            },
                        )
                    });
                    self.post_beside(
                        slug,
                        Some(seq),
                        format!(
                            "Opened #{} to revert #{}. I merge it once its checks pass.",
                            pr.number, m.number
                        ),
                    );
                    if let Some(stage) = stage_of(&ledger, &m)
                        && !stages.contains(&stage)
                    {
                        stages.push(stage);
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    warn!(project = slug, pr = m.number, error = %e, "doppel: opening a revert failed");
                    failed.get_or_insert(e);
                }
            }
        }
        for stage in stages {
            if self.pull_back(app, slug, stage) {
                self.post_beside(slug, Some(seq), pulled_back_line(stage));
            }
        }
        emit_changed(app, slug);
        match failed {
            Some(e) => Err(format!("GitHub did not open the revert: {e}")),
            None => Ok(()),
        }
    }

    /// Merge the reverts doppel opened on the developer's Undo once their
    /// checks pass on the commit GitHub made; one that fails, is closed or
    /// changed is the developer's from then on.
    pub(super) async fn merge_reverts<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        root: &Path,
    ) {
        let open: Vec<(MergedPr, RevertPr, u64)> = self
            .ledger(slug)
            .merged
            .iter()
            .filter_map(|m| {
                let revert = m.reverted.as_ref()?;
                let pr = revert.pr.as_ref()?;
                (pr.state == RevertState::Open).then(|| (m.clone(), pr.clone(), revert.at_ms))
            })
            .collect();
        let mut told = false;
        for (m, opened, opened_ms) in open {
            let number = opened.number;
            let (state, head, rollup) = match crate::commands::github::pr_state(
                root,
                number,
                &opened.url,
            )
            .await
            {
                Ok(read) => read,
                Err(e) => {
                    warn!(project = slug, pr = number, error = %e, "doppel: reading a revert failed");
                    continue;
                }
            };
            let checks = watch::rollup(Some(&rollup));
            let mut step = revert_step(&opened, opened_ms, &state, &head, checks, now_ms());
            if step == RevertStep::Merge {
                let allowed = || {
                    let ledger = self.ledger(slug);
                    revert_waits(&ledger, &m.url, &head)
                };
                step = match crate::commands::github::merge_revert(
                    root,
                    number,
                    &opened.url,
                    &head,
                    allowed,
                )
                .await
                {
                    Ok(DependabotMergeOutcome::Merged) => RevertStep::Done,
                    Ok(DependabotMergeOutcome::Waiting) => RevertStep::Wait,
                    Err(e) => {
                        warn!(project = slug, pr = number, error = %e, "doppel: merging a revert failed");
                        RevertStep::Yours("could not be merged")
                    }
                };
            }
            let (to, line) = match step {
                RevertStep::Wait | RevertStep::Merge => continue,
                RevertStep::Done => (
                    RevertState::Merged,
                    format!("Reverted #{}: #{number} is merged.", m.number),
                ),
                RevertStep::Yours(why) => (
                    RevertState::Yours,
                    format!(
                        "#{number}, the revert of #{}, {why}, so merging it is yours now.",
                        m.number
                    ),
                ),
            };
            if self.mutate(slug, |ledger, _| {
                ledger.note_revert_state(m.number, &m.url, to)
            }) {
                info!(project = slug, pr = m.number, revert = number, state = ?to, "doppel: a revert moved on");
                self.post_beside(slug, m.line_seq, line);
                told = true;
            }
        }
        if told {
            emit_changed(app, slug);
        }
    }

    /// Notice a revert of one of doppel's merges of the last week on the
    /// default branch, read at most every [`REVERT_CHECK_GAP_MS`], and stop
    /// merging that work in the project.
    pub(super) async fn notice_reverts<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        slug: &str,
        root: &Path,
    ) {
        let now = now_ms();
        let ledger = self.ledger(slug);
        let Some(newest) = ledger
            .merged
            .iter()
            .filter(|m| m.reverted.is_none() && now.saturating_sub(m.at_ms) <= REVERT_LOOKBACK_MS)
            .max_by_key(|m| m.at_ms)
        else {
            return;
        };
        {
            let mut checked = REVERTS_CHECKED
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let last = checked.entry(slug.to_string()).or_default();
            if now.saturating_sub(*last) < REVERT_CHECK_GAP_MS {
                return;
            }
            *last = now;
        }
        let commits = match crate::commands::github::default_branch_commits(
            root,
            newest.number,
            &newest.url,
        )
        .await
        {
            Ok(commits) => commits,
            Err(e) => {
                warn!(project = slug, error = %e, "doppel: reading the default branch for reverts failed");
                return;
            }
        };
        let mut told = false;
        for m in reverted_among(&ledger, &commits, now) {
            let noted = self.mutate(slug, |ledger, now| {
                ledger.note_reverted(
                    m.number,
                    &m.url,
                    Revert {
                        at_ms: now,
                        pr: None,
                    },
                )
            });
            if !noted {
                continue;
            }
            info!(
                project = slug,
                pr = m.number,
                "doppel: noticed a revert of its merge"
            );
            let mut line = format!("#{} was reverted.", m.number);
            if let Some(stage) = stage_of(&ledger, &m)
                && self.pull_back(app, slug, stage)
            {
                line.push(' ');
                line.push_str(&pulled_back_line(stage));
            }
            self.post_beside(slug, m.line_seq, line);
            told = true;
        }
        if told {
            emit_changed(app, slug);
        }
    }

    /// Stop merging `stage`'s work in `slug`: where its level is Merge, the
    /// project's own goes to Handle. `true` when it changed.
    fn pull_back<R: Runtime>(&self, app: &AppHandle<R>, slug: &str, stage: WorkStage) -> bool {
        let state = app.state::<AppHandleState>();
        let Ok(store) = state.config_store.lock() else {
            return false;
        };
        if crate::commands::doppel::config_for_project(&store, slug).level(stage)
            != Some(Level::Merge)
        {
            return false;
        }
        match set_project_stage_in(&store, slug, stage, Some(Level::Handle)) {
            Ok(()) => {
                info!(project = slug, stage = ?stage, "doppel: stopped merging after a revert");
                true
            }
            Err(e) => {
                warn!(project = slug, error = %e, "doppel: lowering a stage after a revert failed");
                false
            }
        }
    }

    /// Post `text` on the job of line `seq` (its card or duty); a line of
    /// its own without one.
    fn post_beside(&self, slug: &str, seq: Option<u64>, text: String) {
        let at = seq.and_then(|seq| self.store.thread_message(slug, seq));
        self.post_message(
            slug,
            ThreadMessage {
                at_ms: now_ms(),
                role: ThreadRole::Event,
                text,
                item_id: at.as_ref().and_then(|m| m.item_id.clone()),
                duty_id: at.and_then(|m| m.duty_id),
                ..ThreadMessage::default()
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened() -> RevertPr {
        RevertPr {
            number: 60,
            url: "https://github.com/a/b/pull/60".into(),
            head_sha: "abc".into(),
            state: RevertState::Open,
        }
    }

    #[test]
    fn a_revert_is_merged_only_green_at_the_commit_github_made() {
        let now = 10 * DAY_MS;
        let step = |state, head, checks| revert_step(&opened(), now - 1, state, head, checks, now);
        assert_eq!(step("OPEN", "abc", Checks::Green), RevertStep::Merge);
        assert_eq!(step("OPEN", "abc", Checks::Pending), RevertStep::Wait);
        assert_eq!(step("OPEN", "abc", Checks::None), RevertStep::Wait);
        assert_eq!(step("MERGED", "abc", Checks::Green), RevertStep::Done);
        assert!(matches!(
            step("CLOSED", "abc", Checks::Green),
            RevertStep::Yours(_)
        ));
        assert!(matches!(
            step("OPEN", "def", Checks::Green),
            RevertStep::Yours(_)
        ));
        assert!(matches!(
            step("OPEN", "abc", Checks::Red),
            RevertStep::Yours(_)
        ));
        assert!(matches!(
            revert_step(
                &opened(),
                now - DAY_MS - 1,
                "OPEN",
                "abc",
                Checks::None,
                now
            ),
            RevertStep::Yours(_)
        ));
    }

    #[test]
    fn only_the_revert_doppel_opened_and_still_waits_on_is_merged() {
        let mut ledger = Ledger::default();
        ledger.note_merged(45, "u/45", "Bump a", 1);
        assert!(!revert_waits(&ledger, "u/45", "abc"), "no revert");
        ledger.note_reverted(
            45,
            "u/45",
            Revert {
                at_ms: 2,
                pr: Some(opened()),
            },
        );
        assert!(revert_waits(&ledger, "u/45", "abc"));
        assert!(!revert_waits(&ledger, "u/45", "def"), "another head");
        assert!(!revert_waits(&ledger, "u/45", ""), "no head");
        assert!(!revert_waits(&ledger, "u/46", "abc"), "another merge");
        ledger.note_revert_state(45, "u/45", RevertState::Yours);
        assert!(!revert_waits(&ledger, "u/45", "abc"), "the developer's now");
    }

    #[test]
    fn a_revert_counts_only_after_the_merge_and_within_the_week() {
        let now = 30 * DAY_MS;
        let mut ledger = Ledger::default();
        ledger.note_merged(45, "u/45", "Bump a from 1 to 2", now - DAY_MS);
        ledger.note_merged(46, "u/46", "Bump b from 1 to 2", now - 8 * DAY_MS);
        ledger.note_merged(47, "u/47", "Bump c from 1 to 2", now - DAY_MS);
        ledger.note_reverted(47, "u/47", Revert::default());
        let commits = vec![
            ("Revert \"Bump a from 1 to 2 (#45)\"".to_string(), now - 10),
            ("Revert \"Bump b from 1 to 2 (#46)\"".to_string(), now - 10),
            ("Revert \"Bump c from 1 to 2 (#47)\"".to_string(), now - 10),
        ];
        let found = |commits: &[(String, u64)]| {
            reverted_among(&ledger, commits, now)
                .iter()
                .map(|m| m.number)
                .collect::<Vec<_>>()
        };
        // #46 is older than a week, #47 is reverted already.
        assert_eq!(found(&commits), vec![45]);
        // The same words before the merge are an older revert.
        let before = vec![(commits[0].0.clone(), now - 2 * DAY_MS)];
        assert!(found(&before).is_empty());
    }

    #[test]
    fn a_dependabot_update_is_maintenance_and_a_fix_has_its_cards_stage() {
        let mut ledger = Ledger::default();
        ledger.note_merged(45, "u/45", "Bump a", 1);
        ledger.note_merged_fix(52, "u/52", "Fix a", 1);
        let update = ledger.merged[0].clone();
        let fix = ledger.merged[1].clone();
        assert_eq!(stage_of(&ledger, &update), Some(WorkStage::Maintain));
        assert_eq!(stage_of(&ledger, &fix), None, "its card is gone");
        ledger.items.push(DoppelItem {
            watch: Some(raum_core::doppel::WATCH_CI.to_string()),
            pr: Some(raum_core::doppel::FixPr {
                number: 52,
                url: "u/52".into(),
                ..raum_core::doppel::FixPr::default()
            }),
            ..DoppelItem::default()
        });
        assert_eq!(stage_of(&ledger, &fix), Some(WorkStage::Test));
    }
}
