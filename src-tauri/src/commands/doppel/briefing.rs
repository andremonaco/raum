//! "While you were away": what doppel found, handled, followed and spent
//! since a moment, counted from the ledgers and the duties — no model
//! involved. And the last seven days: what doppel cost beside what came of
//! it ([`doppel_week`], plan 20 §3.2).

use std::cmp::Reverse;
use std::collections::BTreeMap;

use raum_core::doppel::duty::covering;
use raum_core::doppel::runtime::{CaughtUpKind, RuntimeGap};
use raum_core::doppel::tally::{Week, week};
use raum_core::doppel::{
    Actor, DismissReason, DoppelItem, DoppelStore, Duty, DutyFilter, DutyKind, DutyState, ItemKind,
    ItemStatus, Ledger, RunRecord,
};
use serde::Serialize;
use tauri::State;

use super::service::{DoppelService, now_ms};
use crate::state::AppHandleState;

/// One card in the briefing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefItem {
    pub project_slug: String,
    pub id: String,
    pub title: String,
    pub kind: ItemKind,
    pub status: ItemStatus,
    /// For a handled card: how it was handled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// A pull request that merged: a fix doppel followed, or a Dependabot bump
/// it merged itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefPr {
    pub project_slug: String,
    pub number: u64,
    pub url: String,
    pub title: String,
}

/// A watch in one project: what answered, or what could not be read. A
/// watch blind in one project says nothing about another.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefWatch {
    pub project_slug: String,
    pub watch: String,
}

/// Something doppel follows, in the briefing: settled in the window, now
/// waiting on the developer, or a failure still reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefDuty {
    pub project_slug: String,
    pub id: String,
    pub kind: DutyKind,
    pub state: DutyState,
    pub title: String,
    pub result: Option<String>,
    /// When it began; for a failure, since when it fails.
    pub since_ms: u64,
    /// A failure still reported, itself or through the duty listed in its
    /// place: while one is listed, nothing is all clear.
    pub standing: bool,
}

/// A span in the window in which raum was closed, so nothing was watched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedSpan {
    pub from_ms: u64,
    pub to_ms: u64,
    /// raum quit; `false` when it stopped without quitting and `from_ms` is
    /// only its last sign of life.
    pub clean: bool,
}

/// Something that came due while raum was closed: a duty, a routine, a
/// focus that expired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefMissed {
    pub project_slug: String,
    pub what: CaughtUpKind,
    pub due_ms: u64,
    /// The duty's title, the routine's name, the focus.
    pub note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// For a duty, what it is now, read from its current state: `done`,
    /// `dropped`, `started` (changed since raum started again) or
    /// `waiting`. `None` for the rest, or a duty no longer kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now: Option<&'static str>,
}

/// The watches of one project nobody looked at while raum was closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefUnwatched {
    pub project_slug: String,
    pub watches: Vec<String>,
    pub from_ms: u64,
    pub to_ms: u64,
    /// The first time one of them answered again after raum started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_again_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoppelBriefing {
    pub since_ms: u64,
    pub until_ms: u64,
    /// Triage looks, background and asked-for. doppel keeps two days of
    /// run history, so a longer absence counts its last two days only.
    pub looks: u32,
    /// What doppel's own runs reported costing, plus the sessions it
    /// started in the window, in millionths of a dollar. Same two-day
    /// limit as `looks` for the runs.
    pub cost_micros: u64,
    /// Created in the window and still live.
    pub raised: Vec<BriefItem>,
    /// Closed in the window, with how.
    pub handled: Vec<BriefItem>,
    pub merged: Vec<BriefPr>,
    /// Watches that got an answer in the window, and the ones that cannot
    /// be read right now, each in its project.
    pub checked: Vec<BriefWatch>,
    pub blind: Vec<BriefWatch>,
    /// What doppel follows, project by project: in each, what waits on the
    /// developer, then failures still reported, then what was settled.
    pub duties: Vec<BriefDuty>,
    /// When raum was closed in the window, oldest first: nothing was
    /// watched then. The briefing says this first.
    pub closed: Vec<ClosedSpan>,
    /// What came due while it was closed, by project, earliest first.
    pub missed: Vec<BriefMissed>,
    /// Watches not looked at while it was closed, per project.
    pub unwatched: Vec<BriefUnwatched>,
}

impl DoppelBriefing {
    fn empty(since_ms: u64, until_ms: u64) -> Self {
        Self {
            since_ms,
            until_ms,
            looks: 0,
            cost_micros: 0,
            raised: Vec::new(),
            handled: Vec::new(),
            merged: Vec::new(),
            checked: Vec::new(),
            blind: Vec::new(),
            duties: Vec::new(),
            closed: Vec::new(),
            missed: Vec::new(),
            unwatched: Vec::new(),
        }
    }

    /// Add the spans raum was closed (`gaps`, those overlapping the
    /// window) and what was caught up on after each, for the projects of
    /// this briefing. A missed duty says what it is now, read from its
    /// current state, never from a stored mark.
    fn absorb_gaps(&mut self, gaps: &[RuntimeGap], projects: &[(String, Ledger, Vec<Duty>)]) {
        for gap in gaps {
            self.closed.push(ClosedSpan {
                from_ms: gap.from_ms,
                to_ms: gap.to_ms,
                clean: gap.clean,
            });
            for (slug, ledger, duties) in projects {
                for c in gap.caught_up.iter().filter(|c| c.project == *slug) {
                    match c.what {
                        CaughtUpKind::Duty | CaughtUpKind::Routine | CaughtUpKind::FocusExpired => {
                            let now = (c.what == CaughtUpKind::Duty)
                                .then(|| {
                                    let id = c.id.as_deref()?;
                                    duties.iter().find(|d| d.id == id).map(|d| duty_now(d, gap))
                                })
                                .flatten();
                            self.missed.push(BriefMissed {
                                project_slug: slug.clone(),
                                what: c.what,
                                due_ms: c.due_ms,
                                note: c.note.clone(),
                                id: c.id.clone(),
                                now,
                            });
                        }
                        CaughtUpKind::Unwatched => {
                            let watches: Vec<String> = c
                                .note
                                .split(", ")
                                .filter(|w| !w.is_empty())
                                .map(str::to_string)
                                .collect();
                            let checked_again_ms = watches
                                .iter()
                                .filter_map(|w| ledger.checked_at_ms.get(w))
                                .filter(|at| **at >= gap.to_ms)
                                .min()
                                .copied();
                            self.unwatched.push(BriefUnwatched {
                                project_slug: slug.clone(),
                                watches,
                                from_ms: gap.from_ms,
                                to_ms: gap.to_ms,
                                checked_again_ms,
                            });
                        }
                        // Said on the card when raum started again.
                        CaughtUpKind::Research | CaughtUpKind::Fix => {}
                    }
                }
            }
        }
        self.closed.sort_by_key(|c| c.from_ms);
        self.missed
            .sort_by(|a, b| (&a.project_slug, a.due_ms).cmp(&(&b.project_slug, b.due_ms)));
        self.unwatched
            .sort_by(|a, b| (&a.project_slug, a.from_ms).cmp(&(&b.project_slug, b.from_ms)));
    }

    /// Add one project's duties: done in the window; live and waiting on
    /// the developer since a moment in the window (blocked, a question);
    /// and every live standing failure once, listed as the duty that
    /// covers it when one does.
    fn absorb_duties(&mut self, slug: &str, duties: &[Duty]) {
        self.absorb_duties_with(slug, duties, &covering(duties));
    }

    /// [`Self::absorb_duties`] with the covers given (standing duty id →
    /// the live duty that stands in for it).
    fn absorb_duties_with(
        &mut self,
        slug: &str,
        duties: &[Duty],
        covers: &BTreeMap<String, String>,
    ) {
        let (since, until) = (self.since_ms, self.until_ms);
        let within = |at: u64| at >= since && at <= until;
        // id → (duty, stands for a failure)
        let mut listed: BTreeMap<&str, (&Duty, bool)> = BTreeMap::new();
        for duty in duties {
            let standing = duty.state.is_live() && duty.kind.standing();
            let settled = duty.state == DutyState::Done && duty.closed_at_ms.is_some_and(within);
            let on_developer = duty.state.is_live()
                && duty.next_actor == Actor::Developer
                && within(duty.actor_since_ms);
            let shown = if standing {
                covers
                    .get(&duty.id)
                    .and_then(|cover| duties.iter().find(|d| d.id == *cover))
                    .unwrap_or(duty)
            } else if settled || on_developer {
                duty
            } else {
                continue;
            };
            let entry = listed.entry(shown.id.as_str()).or_insert((shown, false));
            entry.1 |= standing;
        }
        let mut lines: Vec<(&Duty, bool)> = listed.into_values().collect();
        // Waiting on the developer, then other live ones (failures), then
        // settled; newest first within each.
        lines.sort_by_key(|(d, _)| {
            (
                !d.state.is_live(),
                d.next_actor != Actor::Developer,
                Reverse(d.closed_at_ms.unwrap_or(d.actor_since_ms)),
                d.id.clone(),
            )
        });
        self.duties
            .extend(lines.into_iter().map(|(d, standing)| BriefDuty {
                project_slug: slug.to_string(),
                id: d.id.clone(),
                kind: d.kind,
                state: d.state,
                title: d.title.clone(),
                result: d.result.clone(),
                since_ms: d.created_at_ms,
                standing,
            }));
    }

    /// Add one project's ledger.
    fn absorb(&mut self, slug: &str, ledger: &Ledger) {
        let (since, until) = (self.since_ms, self.until_ms);
        let within = |at: u64| at >= since && at <= until;
        let runs: Vec<&RunRecord> = ledger.runs.iter().filter(|r| within(r.at_ms)).collect();
        self.looks += runs
            .iter()
            .filter(|r| !r.strong && !r.scout && !r.study && r.duty.is_none())
            .count() as u32;
        self.cost_micros += runs
            .iter()
            .filter_map(|r| r.cost_usd)
            .map(|usd| (usd * 1e6).round() as u64)
            .sum::<u64>();
        self.cost_micros += ledger
            .items
            .iter()
            .filter(|i| i.dispatched && within(i.dispatched_at_ms))
            .map(|i| i.dispatch_cost_micros)
            .sum::<u64>();

        let brief = |item: &DoppelItem, why: Option<String>| BriefItem {
            project_slug: slug.to_string(),
            id: item.id.clone(),
            title: item.title.clone(),
            kind: item.kind,
            status: item.status,
            why,
        };
        for item in &ledger.items {
            if item.status.is_live()
                && item.status != ItemStatus::Snoozed
                && within(item.created_at_ms)
            {
                self.raised.push(brief(item, None));
            }
            if item.closed_at().is_some_and(within) {
                self.handled.push(brief(item, Some(closed_why(item))));
            }
            // A fix's pull request is final once merged; its item was last
            // touched when that was seen.
            if let Some(pr) = item.pr.as_ref().filter(|pr| pr.state == "merged")
                && item.dispatched
                && within(item.updated_at_ms)
            {
                self.merged.push(BriefPr {
                    project_slug: slug.to_string(),
                    number: pr.number,
                    url: pr.url.clone(),
                    title: item.title.clone(),
                });
            }
        }
        self.merged.extend(
            ledger
                .merged
                .iter()
                .filter(|m| within(m.at_ms))
                .map(|m| BriefPr {
                    project_slug: slug.to_string(),
                    number: m.number,
                    url: m.url.clone(),
                    title: m.title.clone(),
                }),
        );
        let watch = |watch: &String| BriefWatch {
            project_slug: slug.to_string(),
            watch: watch.clone(),
        };
        self.checked.extend(
            ledger
                .checked_at_ms
                .iter()
                .filter(|(_, at)| within(**at))
                .map(|(w, _)| watch(w)),
        );
        self.blind.extend(ledger.blind.keys().map(watch));
    }

    /// Order what was gathered: risks first, then the newest; duties by
    /// project, each project's in the order `absorb_duties` gave them.
    fn finish(mut self, projects: &[(String, Ledger, Vec<Duty>)]) -> Self {
        let created = |b: &BriefItem| {
            projects
                .iter()
                .find(|(slug, _, _)| *slug == b.project_slug)
                .and_then(|(_, l, _)| l.items.iter().find(|i| i.id == b.id))
                .map_or((false, false, 0, 0), |i| {
                    (
                        i.kind == ItemKind::Risk,
                        i.toastworthy(),
                        i.created_at_ms,
                        i.closed_at().unwrap_or_default(),
                    )
                })
        };
        self.raised.sort_by_key(|b| {
            let (risk, urgent, at, _) = created(b);
            Reverse((risk, urgent, at))
        });
        self.handled.sort_by_key(|b| Reverse(created(b).3));
        for list in [&mut self.checked, &mut self.blind] {
            list.sort();
            list.dedup();
        }
        self.duties
            .sort_by(|a, b| a.project_slug.cmp(&b.project_slug));
        self
    }
}

/// What a duty that came due in `gap` is now.
fn duty_now(duty: &Duty, gap: &RuntimeGap) -> &'static str {
    match duty.state {
        DutyState::Done => "done",
        DutyState::Dropped => "dropped",
        _ if duty.updated_at_ms > gap.to_ms => "started",
        _ => "waiting",
    }
}

/// How a closed item was handled, in a few words.
fn closed_why(item: &DoppelItem) -> String {
    let note = item
        .note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty());
    let with_note = |what: &str| match note {
        Some(n) => format!("{what}: {n}"),
        None => what.to_string(),
    };
    match item.status {
        ItemStatus::Done => {
            if let Some(pr) = item.pr.as_ref().filter(|pr| pr.state == "merged") {
                format!("pull request #{} merged", pr.number)
            } else if item.dismiss_reason == Some(DismissReason::AlreadyDone) {
                "you marked it done".to_string()
            } else if item.dispatched && item.claimed_by.is_some() {
                with_note(if item.dispatch_auto {
                    "fixed by a session doppel started"
                } else {
                    "fixed by a session started from the card"
                })
            } else if item.claimed_by.is_some() {
                with_note("handled in a session")
            } else {
                with_note("verified gone")
            }
        }
        ItemStatus::Dismissed if item.dismiss_reason == Some(DismissReason::Wrong) => {
            "dismissed by you as wrong".to_string()
        }
        ItemStatus::Dismissed => "dismissed by you".to_string(),
        ItemStatus::Ignored if item.handled_outside => "handled elsewhere".to_string(),
        ItemStatus::Ignored => "left alone".to_string(),
        ItemStatus::Retired => {
            note.map_or_else(|| "no longer relevant".to_string(), str::to_string)
        }
        ItemStatus::Open | ItemStatus::Claimed | ItemStatus::Landed | ItemStatus::Snoozed => {
            String::new()
        }
    }
}

/// The briefing for each project's ledger and duties between `since_ms`
/// and `until_ms`.
fn briefing(
    projects: &[(String, Ledger, Vec<Duty>)],
    gaps: &[RuntimeGap],
    since_ms: u64,
    until_ms: u64,
) -> DoppelBriefing {
    let mut out = DoppelBriefing::empty(since_ms, until_ms);
    for (slug, ledger, duties) in projects {
        out.absorb(slug, ledger);
        out.absorb_duties(slug, duties);
    }
    out.absorb_gaps(gaps, projects);
    out.finish(projects)
}

/// The duties a briefing since `since_ms` reads: every live one (a failure
/// that began long ago is still reported) and every one changed since.
fn briefing_duties(store: &DoppelStore, slug: &str, since_ms: u64) -> Vec<Duty> {
    let mut duties = store.duties(slug, DutyFilter::Live);
    duties.extend(
        store
            .duties(slug, DutyFilter::TouchedSince(since_ms))
            .into_iter()
            .filter(|d| !d.state.is_live()),
    );
    duties
}

/// The projects a summary of "all projects" covers: every one not hidden.
fn visible_slugs(state: &AppHandleState) -> Vec<String> {
    state
        .config_store
        .lock()
        .ok()
        .map(|store| {
            store
                .list_project_slugs()
                .unwrap_or_default()
                .into_iter()
                .filter(|slug| {
                    store
                        .read_project(slug)
                        .ok()
                        .flatten()
                        .is_some_and(|p| !p.hidden)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What doppel cost and what came of it over the last seven days, in one
/// project or summed over every visible one. Counted from each ledger's
/// day tally and what the ledger keeps (`tally::week`), no model involved.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DoppelWeek {
    /// Midnight UTC of the first day counted.
    pub since_ms: u64,
    /// Days counted: 7, fewer when doppel has not run that long, 0 when it
    /// never ran.
    pub days: u32,
    /// Its runs (reported or estimated) and the sessions it started, in
    /// millionths of a dollar.
    pub cost_micros: u64,
    /// How much of `cost_micros` is estimated from tokens and list prices.
    pub estimated_micros: u64,
    /// Runs neither reported nor estimated: not in `cost_micros`.
    pub unpriced_runs: u32,
    pub looks: u32,
    /// Looks that changed nothing.
    pub empty_looks: u32,
    pub failed_runs: u32,
    /// Cards doppel added, and closed.
    pub cards: u32,
    pub closed_by_doppel: u32,
    pub investigations: u32,
    pub fixes_started: u32,
    pub prs_merged: u32,
    /// What doppel reported, by how the developer took it in those days.
    pub acted: u32,
    pub turned_down: u32,
    pub wrong: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl DoppelWeek {
    /// The sum of `weeks` (one per project) at `now_ms`: from the earliest
    /// first day counted, as many days as the project known longest.
    fn of(weeks: &[Week], now_ms: u64) -> Self {
        let mut out = Self {
            since_ms: weeks
                .iter()
                .map(|w| w.since_ms)
                .min()
                .unwrap_or_else(|| week(&Ledger::default(), now_ms).since_ms),
            days: weeks.iter().map(|w| w.days).max().unwrap_or(0),
            ..Self::default()
        };
        for w in weeks {
            let r = &w.runs;
            out.cost_micros += r.cost_micros + r.estimated_micros + w.sessions_cost_micros;
            out.estimated_micros += r.estimated_micros;
            out.unpriced_runs += r.unpriced;
            out.looks += r.looks;
            out.empty_looks += r.empty_looks;
            out.failed_runs += r.failed;
            out.cards += r.cards;
            out.closed_by_doppel += r.closed;
            out.investigations += r.investigations;
            out.fixes_started += w.fixes_started;
            out.prs_merged += w.prs_merged;
            out.acted += w.acted;
            out.turned_down += w.turned_down;
            out.wrong += w.wrong;
            out.input_tokens += r.input_tokens;
            out.output_tokens += r.output_tokens;
        }
        out
    }
}

/// [`doppel_week`] at `now_ms`.
fn week_of(
    state: &AppHandleState,
    svc: &DoppelService,
    project_slug: Option<String>,
    now_ms: u64,
) -> DoppelWeek {
    let slugs = match project_slug {
        Some(slug) => vec![slug],
        None => visible_slugs(state),
    };
    let weeks: Vec<Week> = slugs
        .iter()
        .map(|slug| week(&svc.ledger(slug), now_ms))
        .collect();
    DoppelWeek::of(&weeks, now_ms)
}

/// The last seven days of one project, or of every visible one (`None`).
#[tauri::command(async)]
pub fn doppel_week(
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    project_slug: Option<String>,
) -> DoppelWeek {
    week_of(&state, &svc, project_slug, now_ms())
}

/// What happened since `since_ms` in one project, or in every visible one
/// (`project_slug = None`).
#[tauri::command(async)]
pub fn doppel_briefing(
    state: State<'_, AppHandleState>,
    svc: State<'_, DoppelService>,
    project_slug: Option<String>,
    since_ms: u64,
) -> DoppelBriefing {
    let slugs = match project_slug {
        Some(slug) => vec![slug],
        None => visible_slugs(&state),
    };
    let projects: Vec<(String, Ledger, Vec<Duty>)> = slugs
        .into_iter()
        .map(|slug| {
            let ledger = svc.ledger(&slug);
            let duties = briefing_duties(svc.store(), &slug, since_ms);
            (slug, ledger, duties)
        })
        .collect();
    let now = now_ms();
    // When raum was closed is news only where doppel watches: with doppel
    // off nothing would have been watched anyway.
    let watched = DoppelService::active_projects_in(&state);
    let gaps = if projects
        .iter()
        .any(|(slug, ..)| watched.iter().any(|(s, ..)| s == slug))
    {
        svc.store().gaps_between(since_ms, now)
    } else {
        Vec::new()
    };
    briefing(&projects, &gaps, since_ms, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use raum_core::doppel::runtime::CaughtUp;
    use raum_core::doppel::{FixPr, MergedPr};

    fn item(id: &str, status: ItemStatus, created: u64, updated: u64) -> DoppelItem {
        DoppelItem {
            id: id.into(),
            title: format!("item {id}"),
            status,
            created_at_ms: created,
            updated_at_ms: updated,
            ..DoppelItem::default()
        }
    }

    #[test]
    fn the_briefing_says_what_was_raised_handled_merged_and_spent() {
        let (since, until) = (1_000, 9_000);
        let mut fixed = item("fixed1", ItemStatus::Done, 500, 4_000);
        fixed.dispatched = true;
        fixed.dispatch_auto = true;
        fixed.dispatched_at_ms = 2_000;
        fixed.dispatch_cost_micros = 300_000;
        fixed.claimed_by = Some("raum-claude-1".into());
        fixed.pr = Some(FixPr {
            number: 12,
            url: "https://x/pr/12".into(),
            state: "merged".into(),
            checks: "green".into(),
            ..FixPr::default()
        });
        let mut risk = item("risk01", ItemStatus::Open, 3_000, 3_000);
        risk.kind = ItemKind::Risk;
        let mut wrong = item("wrong1", ItemStatus::Dismissed, 100, 5_000);
        wrong.dismiss_reason = Some(DismissReason::Wrong);
        let mut outside = item("away01", ItemStatus::Ignored, 100, 6_000);
        outside.handled_outside = true;
        let ledger = Ledger {
            items: vec![
                item("next01", ItemStatus::Open, 2_000, 2_000),
                risk,
                item("old001", ItemStatus::Open, 10, 10), // before the window
                item("snooze", ItemStatus::Snoozed, 2_500, 2_500),
                fixed,
                wrong,
                outside,
                item("gone01", ItemStatus::Retired, 100, 500), // closed before
            ],
            runs: vec![
                RunRecord {
                    at_ms: 1_500,
                    cost_usd: Some(0.01),
                    ..RunRecord::default()
                },
                RunRecord {
                    at_ms: 1_600,
                    strong: true,
                    cost_usd: Some(0.5),
                    ..RunRecord::default()
                },
                RunRecord {
                    at_ms: 1_700,
                    scout: true,
                    ..RunRecord::default()
                },
                RunRecord {
                    at_ms: 500, // before the window
                    cost_usd: Some(9.0),
                    ..RunRecord::default()
                },
            ],
            merged: vec![MergedPr {
                number: 40,
                url: "https://x/pr/40".into(),
                title: "Bump serde from 1.0.1 to 1.0.2".into(),
                at_ms: 7_000,
            }],
            checked_at_ms: [("ci".to_string(), 8_000), ("issues".to_string(), 500)]
                .into_iter()
                .collect(),
            blind: [("security_alerts".to_string(), "no permission".to_string())]
                .into_iter()
                .collect(),
            ..Ledger::default()
        };
        let b = briefing(&[("p".to_string(), ledger, Vec::new())], &[], since, until);
        assert_eq!((b.since_ms, b.until_ms), (since, until));
        assert_eq!(b.looks, 1, "the look, not the investigation or the scout");
        assert_eq!(b.cost_micros, 10_000 + 500_000 + 300_000);
        let ids = |l: &[BriefItem]| l.iter().map(|b| b.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&b.raised), ["risk01", "next01"], "risk first");
        assert_eq!(
            ids(&b.handled),
            ["away01", "wrong1", "fixed1"],
            "newest first"
        );
        let why = |id: &str| {
            b.handled
                .iter()
                .find(|h| h.id == id)
                .and_then(|h| h.why.clone())
        };
        assert_eq!(why("fixed1").as_deref(), Some("pull request #12 merged"));
        assert_eq!(why("wrong1").as_deref(), Some("dismissed by you as wrong"));
        assert_eq!(why("away01").as_deref(), Some("handled elsewhere"));
        assert!(b.raised.iter().all(|r| r.why.is_none()));
        let merged: Vec<u64> = b.merged.iter().map(|m| m.number).collect();
        assert_eq!(merged, [12, 40]);
        let watches = |l: &[BriefWatch]| {
            l.iter()
                .map(|w| (w.project_slug.clone(), w.watch.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(watches(&b.checked), [("p".to_string(), "ci".to_string())]);
        assert_eq!(
            watches(&b.blind),
            [("p".to_string(), "security_alerts".to_string())]
        );
    }

    #[test]
    fn a_watch_blind_in_one_project_is_still_checked_in_another() {
        let ledger = |checked: &[&str], blind: &[&str]| Ledger {
            checked_at_ms: checked.iter().map(|w| ((*w).to_string(), 5)).collect(),
            blind: blind
                .iter()
                .map(|w| ((*w).to_string(), "no permission".to_string()))
                .collect(),
            ..Ledger::default()
        };
        let b = briefing(
            &[
                ("shop".to_string(), ledger(&["issues"], &["ci"]), Vec::new()),
                (
                    "raum".to_string(),
                    ledger(&["ci", "issues"], &[]),
                    Vec::new(),
                ),
                ("blog".to_string(), ledger(&["ci"], &["ci"]), Vec::new()),
            ],
            &[],
            1,
            10,
        );
        let pairs = |l: &[BriefWatch]| {
            l.iter()
                .map(|w| format!("{}/{}", w.project_slug, w.watch))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            pairs(&b.checked),
            ["blog/ci", "raum/ci", "raum/issues", "shop/issues"]
        );
        assert_eq!(pairs(&b.blind), ["blog/ci", "shop/ci"]);
        let json = serde_json::to_value(&b).unwrap();
        assert_eq!(
            json["blind"][1],
            serde_json::json!({ "projectSlug": "shop", "watch": "ci" })
        );
    }

    /// A config store with projects `p1`, `p2` and the hidden `h`, and a
    /// service whose ledgers are kept in `dir`.
    fn three_projects(dir: &std::path::Path) -> (AppHandleState, DoppelService) {
        use raum_core::store::ConfigStore;
        let config = ConfigStore::new(dir.join("config"));
        config.ensure_layout().unwrap();
        for (slug, hidden) in [("p1", false), ("p2", false), ("h", true)] {
            let root = dir.join(slug);
            std::fs::create_dir_all(&root).unwrap();
            let mut project = raum_core::project::project_with_defaults(slug, root);
            project.slug = slug.into();
            project.hidden = hidden;
            config.write_project(&project).unwrap();
        }
        let state = AppHandleState {
            config_store: std::sync::Mutex::new(config),
            ..AppHandleState::default()
        };
        (state, DoppelService::with_root(&dir.join("doppel")))
    }

    #[test]
    fn the_week_adds_runs_sessions_and_responses() {
        use raum_core::doppel::tally::DAY_MS;
        use raum_core::doppel::{Reported, Response, RunOutcome};
        let dir = tempfile::tempdir().unwrap();
        let (state, svc) = three_projects(dir.path());
        let now = 400 * DAY_MS + 1_000;
        let busy = |slug: &str, cost: Option<f64>, estimate: Option<f64>| {
            svc.mutate(slug, |ledger, _| {
                ledger.record_run(RunRecord {
                    at_ms: now - DAY_MS,
                    cost_usd: cost,
                    estimated_cost_usd: estimate,
                    added: 1,
                    outcome: RunOutcome::Changed,
                    input_tokens: 1_000,
                    output_tokens: 100,
                    ..RunRecord::default()
                });
                ledger.record_run(RunRecord {
                    at_ms: now,
                    ..RunRecord::default()
                });
                ledger.memory.push(Reported {
                    id: "r1".into(),
                    response: Response::Acted,
                    at_ms: now,
                    ..Reported::default()
                });
                ledger.items.push(DoppelItem {
                    id: "fix001".into(),
                    dispatched: true,
                    dispatched_at_ms: now - 10,
                    dispatch_cost_micros: 100_000,
                    fix_branch: Some("doppel/fix001".into()),
                    ..DoppelItem::default()
                });
                true
            });
        };
        busy("p1", Some(0.5), None);
        // Codex reports no cost: an estimate.
        busy("p2", None, Some(0.25));
        busy("h", Some(9.0), None);

        let p1 = week_of(&state, &svc, Some("p1".into()), now);
        assert_eq!(p1.days, 2);
        assert_eq!(p1.since_ms, (now / DAY_MS - 1) * DAY_MS);
        assert_eq!((p1.cost_micros, p1.estimated_micros), (600_000, 0));
        assert_eq!((p1.looks, p1.empty_looks, p1.cards), (2, 1, 1));
        assert_eq!((p1.fixes_started, p1.acted, p1.unpriced_runs), (1, 1, 1));
        let p2 = week_of(&state, &svc, Some("p2".into()), now);
        assert_eq!((p2.cost_micros, p2.estimated_micros), (350_000, 250_000));

        // Every visible project, summed; the hidden one left out.
        let all = week_of(&state, &svc, None, now);
        assert_eq!(all.cost_micros, 950_000);
        assert_eq!(all.estimated_micros, 250_000);
        assert_eq!((all.looks, all.cards, all.fixes_started), (4, 2, 2));
        assert_eq!(
            (all.acted, all.input_tokens, all.output_tokens),
            (2, 2_000, 200)
        );
        assert_eq!(all.days, 2);

        // Nothing ran anywhere: no days, nothing spent.
        let quiet = tempfile::tempdir().unwrap();
        let (state, svc) = three_projects(quiet.path());
        let none = week_of(&state, &svc, None, now);
        assert_eq!((none.days, none.cost_micros, none.looks), (0, 0, 0));
        assert_eq!(none.since_ms, (now / DAY_MS - 6) * DAY_MS);
    }

    #[test]
    fn the_week_serialises_to_the_agreed_shape() {
        let json = serde_json::to_value(DoppelWeek::of(&[], 0)).unwrap();
        let keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut expected = vec![
            "sinceMs",
            "days",
            "costMicros",
            "estimatedMicros",
            "unpricedRuns",
            "looks",
            "emptyLooks",
            "failedRuns",
            "cards",
            "closedByDoppel",
            "investigations",
            "fixesStarted",
            "prsMerged",
            "acted",
            "turnedDown",
            "wrong",
            "inputTokens",
            "outputTokens",
        ];
        let mut keys = keys;
        keys.sort_unstable();
        expected.sort_unstable();
        assert_eq!(keys, expected);
        assert!(json["costMicros"].is_u64() && json["days"].is_u64());
    }

    #[test]
    fn the_briefing_serialises_to_the_agreed_shape() {
        let mut ledger = Ledger::default();
        ledger.items.push(item("a", ItemStatus::Open, 5, 5));
        let b = briefing(&[("p".to_string(), ledger, Vec::new())], &[], 1, 10);
        let json = serde_json::to_value(&b).unwrap();
        for key in [
            "sinceMs",
            "untilMs",
            "looks",
            "costMicros",
            "raised",
            "handled",
            "merged",
            "checked",
            "blind",
            "duties",
            "closed",
            "missed",
            "unwatched",
        ] {
            assert!(json.get(key).is_some(), "{key}");
        }
        assert_eq!(
            json["raised"][0],
            serde_json::json!({
                "projectSlug": "p",
                "id": "a",
                "title": "item a",
                "kind": "loose_end",
                "status": "open",
            })
        );
    }

    fn gap(from: u64, to: u64, clean: bool, caught_up: Vec<CaughtUp>) -> RuntimeGap {
        RuntimeGap {
            id: 1,
            from_ms: from,
            to_ms: to,
            clean,
            interrupted: Vec::new(),
            caught_up,
        }
    }

    fn came_due(
        project: &str,
        what: CaughtUpKind,
        due: u64,
        note: &str,
        id: Option<&str>,
    ) -> CaughtUp {
        CaughtUp {
            project: project.into(),
            what,
            due_ms: due,
            note: note.into(),
            id: id.map(str::to_string),
        }
    }

    #[test]
    fn the_briefing_names_the_closed_span_first() {
        let (since, until) = (1_000, 90_000);
        let gaps = [
            gap(
                40_000,
                60_000,
                false,
                vec![
                    came_due("shop", CaughtUpKind::Unwatched, 40_000, "ci, issues", None),
                    came_due("blog", CaughtUpKind::Routine, 50_000, "staging green", None),
                    came_due("shop", CaughtUpKind::Research, 40_000, "card", Some("c1")),
                ],
            ),
            gap(2_000, 10_000, true, Vec::new()),
        ];
        let shop = Ledger {
            checked_at_ms: [
                ("ci".to_string(), 61_000),
                ("issues".to_string(), 65_000),
                ("audit".to_string(), 30_000),
            ]
            .into_iter()
            .collect(),
            ..Ledger::default()
        };
        let projects = [("shop".to_string(), shop, Vec::new())];
        let b = briefing(&projects, &gaps, since, until);
        // Both spans, oldest first, whatever project the briefing is for.
        assert_eq!(
            b.closed,
            [
                ClosedSpan {
                    from_ms: 2_000,
                    to_ms: 10_000,
                    clean: true
                },
                ClosedSpan {
                    from_ms: 40_000,
                    to_ms: 60_000,
                    clean: false
                },
            ]
        );
        // Only this briefing's projects; a cut-off investigation was said on
        // its card and is not repeated.
        assert!(b.missed.is_empty());
        assert_eq!(
            b.unwatched,
            [BriefUnwatched {
                project_slug: "shop".into(),
                watches: vec!["ci".into(), "issues".into()],
                from_ms: 40_000,
                to_ms: 60_000,
                checked_again_ms: Some(61_000),
            }]
        );
        let json = serde_json::to_value(&b).unwrap();
        assert_eq!(
            json["closed"][1],
            serde_json::json!({ "fromMs": 40_000, "toMs": 60_000, "clean": false })
        );
        assert_eq!(json["unwatched"][0]["checkedAgainMs"], 61_000);
        // No gap: nothing about it, and nothing else changes.
        let none = briefing(&projects, &[], since, until);
        assert!(none.closed.is_empty() && none.missed.is_empty() && none.unwatched.is_empty());
    }

    #[test]
    fn a_missed_duty_shows_its_state_now() {
        let g = gap(
            10_000,
            20_000,
            true,
            vec![
                came_due("p", CaughtUpKind::Duty, 12_000, "CI on main", Some("done1")),
                came_due("p", CaughtUpKind::Duty, 15_000, "e2e on abc", Some("wait1")),
                came_due(
                    "p",
                    CaughtUpKind::Duty,
                    11_000,
                    "lint on abc",
                    Some("step1"),
                ),
                came_due("p", CaughtUpKind::Duty, 13_000, "gone", Some("gone1")),
                came_due(
                    "p",
                    CaughtUpKind::FocusExpired,
                    14_000,
                    "demo by Friday",
                    Some("f1"),
                ),
            ],
        );
        let duty = |id: &str, state: DutyState, updated: u64| Duty {
            id: id.into(),
            state,
            updated_at_ms: updated,
            ..Duty::default()
        };
        let duties = vec![
            // Due in the gap, done after the start.
            duty("done1", DutyState::Done, 21_000),
            // Untouched since the gap.
            duty("wait1", DutyState::Waiting, 5_000),
            // A step taken after the start.
            duty("step1", DutyState::Open, 25_000),
        ];
        let b = briefing(
            &[("p".to_string(), Ledger::default(), duties)],
            &[g],
            1_000,
            30_000,
        );
        let got: Vec<(&str, Option<&str>)> =
            b.missed.iter().map(|m| (m.note.as_str(), m.now)).collect();
        assert_eq!(
            got,
            [
                ("lint on abc", Some("started")),
                ("CI on main", Some("done")),
                ("gone", None),
                ("demo by Friday", None),
                ("e2e on abc", Some("waiting")),
            ]
        );
        let json = serde_json::to_value(&b.missed[1]).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "projectSlug": "p",
                "what": "duty",
                "dueMs": 12_000,
                "note": "CI on main",
                "id": "done1",
                "now": "done",
            })
        );
    }

    #[test]
    fn how_an_item_closed_is_said_plainly() {
        let mut done = item("x", ItemStatus::Done, 0, 0);
        done.note = Some("The test exists now.".into());
        assert_eq!(closed_why(&done), "verified gone: The test exists now.");
        done.claimed_by = Some("s".into());
        assert_eq!(
            closed_why(&done),
            "handled in a session: The test exists now."
        );
        done.dispatched = true;
        assert!(closed_why(&done).starts_with("fixed by a session started from the card"));
        done.dismiss_reason = Some(DismissReason::AlreadyDone);
        done.dispatched = false;
        assert_eq!(closed_why(&done), "you marked it done");
        let mut retired = item("y", ItemStatus::Retired, 0, 0);
        assert_eq!(closed_why(&retired), "no longer relevant");
        retired.note = Some("Aged out without action.".into());
        assert_eq!(closed_why(&retired), "Aged out without action.");
        assert_eq!(
            closed_why(&item("z", ItemStatus::Ignored, 0, 0)),
            "left alone"
        );
    }
}

#[cfg(test)]
mod duty_tests;
