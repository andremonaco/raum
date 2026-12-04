//! "While you were away": what doppel found, handled, followed and spent
//! since a moment, counted from the ledgers and the duties — no model
//! involved.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use raum_core::doppel::duty::covering;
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
        }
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
            .filter(|r| !r.strong && !r.scout && !r.study)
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
    since_ms: u64,
    until_ms: u64,
) -> DoppelBriefing {
    let mut out = DoppelBriefing::empty(since_ms, until_ms);
    for (slug, ledger, duties) in projects {
        out.absorb(slug, ledger);
        out.absorb_duties(slug, duties);
    }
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
        None => state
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
            .unwrap_or_default(),
    };
    let projects: Vec<(String, Ledger, Vec<Duty>)> = slugs
        .into_iter()
        .map(|slug| {
            let ledger = svc.ledger(&slug);
            let duties = briefing_duties(svc.store(), &slug, since_ms);
            (slug, ledger, duties)
        })
        .collect();
    briefing(&projects, since_ms, now_ms())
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
            }],
            checked_at_ms: [("ci".to_string(), 8_000), ("issues".to_string(), 500)]
                .into_iter()
                .collect(),
            blind: [("security_alerts".to_string(), "no permission".to_string())]
                .into_iter()
                .collect(),
            ..Ledger::default()
        };
        let b = briefing(&[("p".to_string(), ledger, Vec::new())], since, until);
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

    #[test]
    fn the_briefing_serialises_to_the_agreed_shape() {
        let mut ledger = Ledger::default();
        ledger.items.push(item("a", ItemStatus::Open, 5, 5));
        let b = briefing(&[("p".to_string(), ledger, Vec::new())], 1, 10);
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
