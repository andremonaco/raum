//! Work the developer asked for in the chat that reaches past one card: a
//! task meant for several projects ([`Effect::Tasks`]), and the dependency
//! updates doppel follows ([`Effect::Updates`]). Each starts the way the
//! developer's own click does: a fix through `dispatch_fix` as theirs, an
//! investigation as one they asked for, an update through its duty's own
//! Fix or Investigate. Each project's thread says what started there,
//! and what did not.
//!
//! [`Effect::Tasks`]: raum_core::doppel::Effect::Tasks
//! [`Effect::Updates`]: raum_core::doppel::Effect::Updates

use raum_core::doppel::duty::maintain;
use raum_core::doppel::duty::work::{ACTION_FIX, ACTION_INVESTIGATE};
use raum_core::doppel::effects::ProjectRef;
use raum_core::doppel::ledger::RequestedTask;
use raum_core::doppel::{Duty, DutyFilter, DutyKind, EscalationMode, ItemStatus, ThreadRole};

use super::{AppHandle, DoppelService, Research, RunSkip, Runtime, skip_text, warn};
use crate::commands::doppel::dispatch::{FixOrigin, dispatch_fix};
use crate::commands::doppel::duties::work as duty_work;

/// Dependency updates started in one project for one message, at most: the
/// rest wait for the next ask, so one message never opens dozens of
/// sessions at once.
pub(crate) const MAX_UPDATE_STARTS: usize = 5;

/// A task the developer asked for in several projects.
#[derive(Debug, Clone, Copy)]
pub(super) struct Task<'a> {
    pub title: &'a str,
    pub why: &'a str,
    pub prompt: &'a str,
    pub mode: Option<EscalationMode>,
    /// Their message, in the project they wrote it in.
    pub message_seq: u64,
}

/// A card for `task` in each project (the live one with its title when there
/// is one), and the start they asked for on it. `Err` only when nothing
/// started anywhere, with the first reason.
pub(super) async fn tasks<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    task: &Task<'_>,
    projects: &[ProjectRef],
) -> Result<(), String> {
    let mut first_error: Option<String> = None;
    let mut any = false;
    for p in projects {
        let Some(id) = card(svc, &p.slug, task) else {
            first_error.get_or_insert_with(|| format!("no card could be added in {}", p.name));
            continue;
        };
        match task.mode {
            None => any = true,
            // A start that did not happen says why on the card itself.
            Some(EscalationMode::Fix) => {
                match dispatch_fix(app, &p.slug, &id, FixOrigin::User).await {
                    Ok(_) => any = true,
                    Err(why) => {
                        first_error.get_or_insert(why);
                    }
                }
            }
            Some(EscalationMode::Research) => {
                research(app, svc, &p.slug, &id);
                any = true;
            }
        }
        crate::commands::doppel::notify(app, &p.slug);
    }
    match first_error {
        Some(why) if !any => Err(why),
        _ => Ok(()),
    }
}

/// The card `task` lands on in `slug`: added as the developer's, or the live
/// one that already has its title. An investigation they asked for counts
/// as their click on it.
fn card(svc: &DoppelService, slug: &str, task: &Task<'_>) -> Option<String> {
    let mut id = None;
    svc.mutate(slug, |ledger, now| {
        let requested = RequestedTask {
            title: task.title,
            why: task.why,
            prompt: task.prompt,
            message_seq: task.message_seq,
        };
        let (found, mut changed) = match ledger.add_requested(requested, now) {
            Ok(id) => (Some(id), true),
            Err(_) => (ledger.live_titled(task.title).map(|i| i.id.clone()), false),
        };
        if task.mode == Some(EscalationMode::Research)
            && let Some(item) = found.as_deref().and_then(|id| ledger.item_mut(id))
            && !item.research_requested
        {
            item.research_requested = true;
            changed = true;
        }
        id = found;
        changed
    });
    id
}

/// An investigation of card `item`, asked for by the developer: said in the
/// thread, run in the background; one that cannot start says why there.
fn research<R: Runtime>(app: &AppHandle<R>, svc: &DoppelService, slug: &str, item: &str) {
    svc.post(
        slug,
        ThreadRole::Event,
        "Asked a stronger agent to look into this.",
        Some(item),
    );
    let (svc, app, slug, item) = (svc.clone(), app.clone(), slug.to_string(), item.to_string());
    tauri::async_runtime::spawn(async move {
        let what = Research::Item(item.clone());
        if let Err(skip) = svc.research(&app, &slug, what, true).await
            && skip != RunSkip::AlreadyRunning
        {
            svc.post(
                &slug,
                ThreadRole::Event,
                &format!("The investigation did not start ({}).", skip_text(skip)),
                Some(&item),
            );
            crate::commands::doppel::notify(&app, &slug);
        }
    });
}

/// In each project, a fix (or an investigation) of every dependency update
/// doppel follows that one settles: a red, major or unclassified Dependabot
/// pull request, an alert, the routine updates one fix can bring. One
/// already being fixed and one the developer held are left alone; past
/// [`MAX_UPDATE_STARTS`] the rest wait. Each fix says itself that it
/// started; one line per project says the rest.
pub(super) async fn updates<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    mode: EscalationMode,
    projects: &[ProjectRef],
) -> Result<(), String> {
    let action = match mode {
        EscalationMode::Fix => ACTION_FIX,
        EscalationMode::Research => ACTION_INVESTIGATE,
    };
    for p in projects {
        let ledger = svc.ledger(&p.slug);
        let being_fixed = |d: &Duty| {
            d.item_id.as_deref().is_some_and(|id| {
                ledger
                    .items
                    .iter()
                    .any(|i| i.id == id && i.status == ItemStatus::Claimed)
            })
        };
        let (busy, waiting): (Vec<Duty>, Vec<Duty>) = svc
            .store()
            .duties(&p.slug, DutyFilter::Live)
            .into_iter()
            .filter(|d| {
                d.kind == DutyKind::Maintain && !maintain::held(d) && d.actions().contains(&action)
            })
            .partition(being_fixed);
        let mut tally = UpdateTally {
            busy: busy.len(),
            more: waiting.len().saturating_sub(MAX_UPDATE_STARTS),
            ..UpdateTally::default()
        };
        for duty in waiting.iter().take(MAX_UPDATE_STARTS) {
            match duty_work::act(app, svc, &p.slug, &duty.id, action, None).await {
                Ok(_) => tally.started += 1,
                Err(why) => {
                    warn!(project = %p.slug, duty = %duty.id, error = %why, "doppel: an update the developer asked for did not start");
                    tally.failed += 1;
                    tally.why.get_or_insert(why);
                }
            }
        }
        if let Some(line) = tally.line(mode) {
            svc.post(&p.slug, ThreadRole::Event, &line, None);
        }
        crate::commands::doppel::notify(app, &p.slug);
    }
    Ok(())
}

/// What became of one project's dependency updates.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct UpdateTally {
    pub started: usize,
    pub busy: usize,
    pub more: usize,
    pub failed: usize,
    pub why: Option<String>,
}

impl UpdateTally {
    /// What the project's thread says beyond the fixes' own lines: that
    /// nothing waited, investigations asked for, what was left and why.
    pub(super) fn line(&self, mode: EscalationMode) -> Option<String> {
        let noun = |n: usize| {
            if n == 1 {
                "dependency update"
            } else {
                "dependency updates"
            }
        };
        let updates = |n: usize| format!("{n} {}", noun(n));
        if self.started + self.busy + self.more + self.failed == 0 {
            return Some(
                match mode {
                    EscalationMode::Fix => "No dependency update here waits for a fix.",
                    EscalationMode::Research => {
                        "No dependency update here waits for an investigation."
                    }
                }
                .to_string(),
            );
        }
        let mut said = Vec::new();
        if mode == EscalationMode::Research && self.started > 0 {
            said.push(format!(
                "Asked a stronger agent to look into {}.",
                updates(self.started)
            ));
        }
        if self.busy > 0 {
            said.push(format!(
                "{} already {} a fix at work.",
                updates(self.busy),
                if self.busy == 1 { "has" } else { "have" }
            ));
        }
        if self.failed > 0 {
            let why = self
                .why
                .as_deref()
                .map(|w| format!(" ({w})"))
                .unwrap_or_default();
            said.push(format!("{} did not start{why}.", updates(self.failed)));
        }
        if self.more > 0 {
            said.push(format!(
                "{} more {} {}: ask again once these are done.",
                self.more,
                noun(self.more),
                if self.more == 1 { "waits" } else { "wait" }
            ));
        }
        (!said.is_empty()).then(|| said.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_with_nothing_to_update_says_so() {
        let none = UpdateTally::default();
        assert_eq!(
            none.line(EscalationMode::Fix).as_deref(),
            Some("No dependency update here waits for a fix.")
        );
        assert_eq!(
            none.line(EscalationMode::Research).as_deref(),
            Some("No dependency update here waits for an investigation.")
        );
    }

    #[test]
    fn fixes_say_themselves_that_they_started_and_the_line_says_the_rest() {
        let started = UpdateTally {
            started: 3,
            ..UpdateTally::default()
        };
        assert_eq!(started.line(EscalationMode::Fix), None);
        assert_eq!(
            started.line(EscalationMode::Research).as_deref(),
            Some("Asked a stronger agent to look into 3 dependency updates.")
        );
        let mixed = UpdateTally {
            started: MAX_UPDATE_STARTS,
            busy: 1,
            more: 2,
            failed: 1,
            why: Some("no harness installed".into()),
        };
        assert_eq!(
            mixed.line(EscalationMode::Fix).as_deref(),
            Some(
                "1 dependency update already has a fix at work. 1 dependency update did not \
                 start (no harness installed). 2 more dependency updates wait: ask again once \
                 these are done."
            )
        );
    }
}
