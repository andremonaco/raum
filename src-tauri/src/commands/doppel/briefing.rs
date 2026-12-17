//! "While you were away": what doppel found, handled, followed and spent
//! since a moment, counted from the ledgers and the duties — no model
//! involved. And the last seven days: what doppel cost beside what came of
//! it, and how much of those days nothing was observed ([`doppel_week`],
//! plan 20 §3.2; `tally::results` for the work it was given).

use std::cmp::Reverse;
use std::collections::BTreeMap;

use raum_core::doppel::duty::covering;
use raum_core::doppel::runtime::RuntimeGap;
use raum_core::doppel::tally::{self, Results, Week, week};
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

/// A span in which raum was closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedSpan {
    pub from_ms: u64,
    pub to_ms: u64,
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
    /// When raum was closed in the window, oldest first. The briefing says this first.
    pub closed: Vec<ClosedSpan>,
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
        }
    }

    /// Add the spans raum was closed (`gaps`, those overlapping the
    /// window).
    fn absorb_gaps(&mut self, gaps: &[RuntimeGap]) {
        self.closed.extend(gaps.iter().map(|gap| ClosedSpan {
            from_ms: gap.from_ms,
            to_ms: gap.to_ms,
        }));
        self.closed.sort_by_key(|c| c.from_ms);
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
            .filter_map(|r| r.cost_usd.or(r.estimated_cost_usd))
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
                // A fix doppel merged is listed with its card above.
                .filter(|m| !m.fix && within(m.at_ms))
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
    out.absorb_gaps(gaps);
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
/// day tally and what the ledger keeps (`tally::week`), and from the
/// attempts' receipts (`tally::results`), no model involved.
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
    /// What came of the work doppel was given, from its attempts' receipts,
    /// with the jobs each count rests on.
    pub results: Results,
    /// How long raum was closed in those days while doppel was on for one
    /// of the projects: nothing was observed then.
    pub unobserved_ms: u64,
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
    let store = svc.store();
    let mut weeks: Vec<Week> = Vec::with_capacity(slugs.len());
    let mut results = Results::default();
    for slug in &slugs {
        let ledger = svc.ledger(slug);
        let w = week(&ledger, now_ms);
        let records = tally::attempt_records(store, slug, w.since_ms);
        let duties = if records.is_empty() {
            Vec::new()
        } else {
            briefing_duties(store, slug, w.since_ms)
        };
        results.add(tally::results(
            slug, &records, &ledger, &duties, w.since_ms, now_ms,
        ));
        weeks.push(w);
    }
    let mut out = DoppelWeek::of(&weeks, now_ms);
    out.results = results;
    // When raum was closed counts only where doppel watches, as in the
    // briefing.
    let gaps = store.gaps_between(out.since_ms, now_ms);
    if !gaps.is_empty()
        && DoppelService::active_projects_in(state)
            .iter()
            .any(|(slug, ..)| slugs.contains(slug))
    {
        out.unobserved_ms = tally::unobserved_ms(&gaps, out.since_ms, now_ms);
    }
    out
}

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feedback {
    Incorrect,
    Unnecessary,
}

/// Owner feedback only annotates an existing result in this project.
/// The receipt key makes a repeated click idempotent.
#[tauri::command(async)]
pub fn doppel_week_feedback<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    svc: State<'_, DoppelService>,
    project_slug: String,
    attempt_id: i64,
    feedback: Feedback,
) -> Result<(), String> {
    let store = svc.store();
    let attempt = store
        .attempt(&project_slug, attempt_id)
        .ok_or("That job is gone.")?;
    let receipt = match feedback {
        Feedback::Incorrect
            if attempt.state == raum_core::doppel::store::delegation::AttemptState::Verified =>
        {
            tally::correction(attempt_id)
        }
        Feedback::Incorrect => return Err("That job has no verified result.".into()),
        Feedback::Unnecessary => tally::unnecessary(attempt_id),
    };
    store
        .record_receipt(&project_slug, &receipt, now_ms())
        .map_err(|e| e.to_string())?;
    super::notify(&app, &project_slug);
    Ok(())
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
                ..MergedPr::default()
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
            "results",
            "unobservedMs",
        ];
        let mut keys = keys;
        keys.sort_unstable();
        expected.sort_unstable();
        assert_eq!(keys, expected);
        assert!(json["costMicros"].is_u64() && json["days"].is_u64());
        assert_eq!(
            json["results"],
            serde_json::json!({
                "eligible": 0, "unasked": 0, "verified": 0, "steppedIn": 0,
                "unnecessary": 0, "corrected": 0, "reverted": 0, "links": [],
            })
        );
    }

    #[test]
    fn the_week_counts_what_came_of_delegated_work_and_what_was_not_watched() {
        use raum_core::doppel::store::delegation::{
            AttemptAction, AttemptKey, AttemptState, DecisionMode, Evidence, Provenance,
            Repository, Reservation, ReserveRequest, Settlement, SourceKind, SourceRef,
        };
        use raum_core::doppel::tally::{DAY_MS, LinkKind};
        let dir = tempfile::tempdir().unwrap();
        let (state, svc) = three_projects(dir.path());
        let now = 400 * DAY_MS + 1_000;
        // An accepted responsibility's investigation, done and verified by
        // doppel on its own, in a visible project and in the hidden one.
        let done = |slug: &str| {
            let store = svc.store();
            let request = ReserveRequest {
                repository: Repository {
                    root: format!("/work/{slug}"),
                    remote: None,
                },
                key: AttemptKey::new("card:ci0001", AttemptAction::Investigate, "abc1234"),
                source: SourceRef {
                    kind: SourceKind::Responsibility,
                    reference: "resp:ci".into(),
                    provenance: Provenance::Automatic,
                    ..SourceRef::default()
                },
                explicit_retry: false,
            };
            let Reservation::New(attempt) =
                store.reserve_attempt(slug, &request, now - 30).unwrap()
            else {
                panic!("not reserved");
            };
            store
                .begin_attempt(slug, attempt.id, &Evidence::default(), now - 20)
                .unwrap();
            let verified = Settlement::new(AttemptState::Verified, DecisionMode::Automatic);
            store
                .settle_attempt(slug, attempt.id, &verified, now - 10)
                .unwrap();
            svc.mutate(slug, |ledger, _| {
                ledger.items.push(DoppelItem {
                    id: "ci0001".into(),
                    title: "CI fails on main".into(),
                    kind: ItemKind::Risk,
                    ..DoppelItem::default()
                });
                true
            });
        };
        done("p1");
        done("h");
        svc.store()
            .record_gap(&RuntimeGap {
                id: 0,
                from_ms: now - 3_000,
                to_ms: now - 1_000,
            })
            .unwrap();

        let p1 = week_of(&state, &svc, Some("p1".into()), now);
        assert_eq!(
            (p1.results.eligible, p1.results.unasked, p1.results.verified),
            (1, 1, 1)
        );
        assert_eq!(p1.results.links.len(), 1);
        let link = &p1.results.links[0];
        assert_eq!(link.kind, LinkKind::Unasked);
        assert_eq!(
            (link.project_slug.as_str(), link.title.as_deref()),
            ("p1", Some("CI fails on main"))
        );
        // doppel is off: raum being closed hid nothing it would have watched.
        assert_eq!(p1.unobserved_ms, 0);
        // Every visible project: the hidden one left out.
        let all = week_of(&state, &svc, None, now);
        assert_eq!((all.results.eligible, all.results.unasked), (1, 1));

        // With doppel on, the span raum was closed is not observed.
        {
            let config = state.config_store.lock().unwrap();
            let mut settings = config.read_config().unwrap();
            settings.doppel.enabled = true;
            config.write_config(&settings).unwrap();
        }
        let p1 = week_of(&state, &svc, Some("p1".into()), now);
        assert_eq!(p1.unobserved_ms, 2_000);
        // The same counts when asked again: nothing is counted twice.
        assert_eq!(week_of(&state, &svc, Some("p1".into()), now), p1);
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

    fn gap(from: u64, to: u64) -> RuntimeGap {
        RuntimeGap {
            id: 1,
            from_ms: from,
            to_ms: to,
        }
    }

    #[test]
    fn the_briefing_names_the_closed_spans() {
        let (since, until) = (1_000, 90_000);
        let gaps = [gap(40_000, 60_000), gap(2_000, 10_000)];
        let projects = [("shop".to_string(), Ledger::default(), Vec::new())];
        let b = briefing(&projects, &gaps, since, until);
        // Both spans, oldest first.
        assert_eq!(
            b.closed,
            [
                ClosedSpan {
                    from_ms: 2_000,
                    to_ms: 10_000,
                },
                ClosedSpan {
                    from_ms: 40_000,
                    to_ms: 60_000,
                },
            ]
        );
        let json = serde_json::to_value(&b).unwrap();
        assert_eq!(
            json["closed"][1],
            serde_json::json!({ "fromMs": 40_000, "toMs": 60_000 })
        );
        // No gap: nothing about it.
        assert!(briefing(&projects, &[], since, until).closed.is_empty());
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
