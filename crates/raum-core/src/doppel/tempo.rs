//! How often doppel checks a project follows how the project is being
//! worked on and whether it runs for others. A project's **tempo** is that
//! cadence and nothing else: how often the watches are polled and how soon
//! a look may follow the last one. Every watch runs at every tempo; quiet
//! only means less often. What doppel works on, how much of the daily
//! budget a project gets and how many dependencies it researches follow the
//! project's situation (`doppel/situation.rs`), not its tempo.
//!
//! | Tempo        | When                                                          | Checks |
//! |--------------|---------------------------------------------------------------|--------|
//! | `Active`     | worked on in the last day and a half, or a lot in the last days | at the configured interval |
//! | `Production` | otherwise, when it runs for others or doppel knows it is deployed | half as often |
//! | `Quiet`      | otherwise                                                     | a few times a day |

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::model::Ledger;
use super::situation::{WorkState, work_state};

const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;
/// Days of activity history kept.
const KEEP_DAYS: u64 = 21;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Tempo {
    Active,
    Production,
    #[default]
    Quiet,
}

/// When and how much a project was worked on, by local-agnostic day number
/// (`unix ms / 86 400 000`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Activity {
    pub last_turn_ms: u64,
    /// Prompts and finished turns per day.
    pub turns_by_day: BTreeMap<u64, u32>,
}

impl Activity {
    /// A prompt was submitted or a turn finished.
    pub fn record_turn(&mut self, now_ms: u64) {
        self.clamp_future(now_ms);
        self.last_turn_ms = self.last_turn_ms.max(now_ms);
        let today = now_ms / DAY_MS;
        *self.turns_by_day.entry(today).or_insert(0) += 1;
        self.turns_by_day
            .retain(|day, _| today.saturating_sub(*day) < KEEP_DAYS);
    }

    /// Bring what was recorded while the clock ran ahead back to `now_ms`:
    /// a turn "tomorrow" would keep the project active, and its day bucket
    /// count towards the last days, until real time caught up. Returns
    /// whether anything changed.
    pub fn clamp_future(&mut self, now_ms: u64) -> bool {
        let mut changed = false;
        if self.last_turn_ms > now_ms {
            self.last_turn_ms = now_ms;
            changed = true;
        }
        let today = now_ms / DAY_MS;
        if self.turns_by_day.range(today + 1..).next().is_some() {
            let ahead: u32 = self.turns_by_day.range(today + 1..).map(|(_, n)| *n).sum();
            self.turns_by_day.retain(|day, _| *day <= today);
            *self.turns_by_day.entry(today).or_insert(0) += ahead;
            changed = true;
        }
        changed
    }

    pub fn turns_since(&self, now_ms: u64, days: u64) -> u32 {
        let today = now_ms / DAY_MS;
        self.turns_by_day
            .iter()
            .filter(|(day, _)| today.saturating_sub(**day) < days)
            .map(|(_, n)| *n)
            .sum()
    }
}

impl Ledger {
    /// How the project is being worked on ([`work_state`]).
    pub fn work_state(&self, now_ms: u64) -> WorkState {
        work_state(&self.activity, &self.situation.inventory, now_ms)
    }

    /// The project's weight when the daily budget is split between
    /// projects ([`super::situation::Situation::weight`]).
    pub fn budget_weight(&self, now_ms: u64) -> u32 {
        self.situation.weight(now_ms, self.work_state(now_ms))
    }

    /// How often doppel checks the project. `Active` while it is being
    /// worked on; else `Production` when something runs for others
    /// ([`super::situation::Situation::operated`]), a health check is
    /// allowed, or doppel learned a deployment fact it may trust (one read
    /// in outside text does not count: anyone can write one); else `Quiet`.
    /// A learned fact sets only the cadence, never a commitment, a weight
    /// or a rung.
    pub fn tempo(&self, now_ms: u64) -> Tempo {
        if matches!(self.work_state(now_ms), WorkState::Active { .. }) {
            Tempo::Active
        } else if self.situation.operated(now_ms)
            || self.knowledge.allowed_probes().next().is_some()
            || self.files_say_deployed()
        {
            Tempo::Production
        } else {
            Tempo::Quiet
        }
    }

    /// The project's own files (never outside text) say it runs somewhere.
    /// Once doppel has shown its overview of the project, that is the
    /// project model's word ([`super::understanding::Understanding::says_deployed`]:
    /// a verified target); before it, a deployment, URL, environment or
    /// service fact doppel learned. It sets the cadence and may prompt the
    /// owner's question whether the project is live; it is never a
    /// commitment.
    pub fn files_say_deployed(&self) -> bool {
        if self.understanding.ready() {
            return self.understanding.says_deployed();
        }
        self.knowledge.facts.iter().any(|f| {
            f.origin.vouched()
                && matches!(
                    f.topic.as_str(),
                    "deploy" | "url" | "environment" | "service"
                )
        })
    }
}

impl Tempo {
    /// The configured heartbeat interval is multiplied by this.
    pub fn heartbeat_factor(self) -> u64 {
        match self {
            Self::Active => 1,
            Self::Production => 2,
            Self::Quiet => 16,
        }
    }

    /// Minimum time between two background looks: an active project hears
    /// back within minutes, the others get what piled up in one batch.
    pub fn look_gap_ms(self) -> u64 {
        match self {
            Self::Active => 2 * 60 * 1000,
            Self::Production => 6 * HOUR_MS,
            Self::Quiet => 24 * HOUR_MS,
        }
    }

    /// The cooldown between two looks selection starts for a focus the
    /// owner set (`select::SelectInput::owner_focus_gap_ms`).
    pub fn elective_gap_ms(self) -> u64 {
        match self {
            Self::Active => 4 * HOUR_MS,
            Self::Production => 12 * HOUR_MS,
            Self::Quiet => 24 * HOUR_MS,
        }
    }

    /// How long before the same dependency is researched again.
    pub fn scout_cooldown_ms(self) -> u64 {
        match self {
            Self::Active => 10 * DAY_MS,
            Self::Production | Self::Quiet => 30 * DAY_MS,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Production => "production",
            Self::Quiet => "quiet",
        }
    }
}

/// How freely doppel works, by how much of the user's budget is left (the
/// day's dollars, or the share of the plan doppel may use up to). The user
/// sets only the budget; this is what turns it into effort: with plenty
/// left doppel does everything, with half gone it drops what can wait, with
/// little left only what is urgent runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pace {
    /// More than half of the budget is left, or there is no budget.
    Full,
    /// Half is gone: no studies, reflections, ideas or dependency research,
    /// and the watches are polled half as often.
    Saving,
    /// A fifth is left: only urgent looks, the watches a quarter as often.
    Low,
    /// Nothing is left.
    Spent,
}

impl Pace {
    /// From the fraction of the budget that is left (`1.0` = untouched).
    #[must_use]
    pub fn from_left(left: f64) -> Self {
        if left > 0.5 {
            Self::Full
        } else if left > 0.2 {
            Self::Saving
        } else if left > 0.0 {
            Self::Low
        } else {
            Self::Spent
        }
    }

    /// The slower of two paces: every budget has to allow the work.
    #[must_use]
    pub fn slower(self, other: Self) -> Self {
        if (other as u8) > (self as u8) {
            other
        } else {
            self
        }
    }

    /// Work that can wait for a better day: getting to know a project,
    /// thinking over its own reports, improvement ideas, dependency research.
    #[must_use]
    pub fn optional(self) -> bool {
        self == Self::Full
    }

    /// Routine work: looks that are not urgent, investigations doppel
    /// starts by itself.
    #[must_use]
    pub fn routine(self) -> bool {
        matches!(self, Self::Full | Self::Saving)
    }

    /// Stretches the time between two polls of the watches.
    #[must_use]
    pub fn heartbeat_factor(self) -> u64 {
        match self {
            Self::Full => 1,
            Self::Saving => 2,
            Self::Low | Self::Spent => 4,
        }
    }
}

/// Split a daily budget between projects by weight
/// ([`Ledger::budget_weight`]). Every project keeps at least `floor` so a
/// quiet one can still raise a security alert, and none more than `total`
/// (`all` should hold `mine`; when it does not, the share still stays
/// within the budget). Computed wide: `total` comes from a hand-editable
/// config.
pub fn budget_share(total: u32, mine: u32, all: &[u32], floor: u32) -> u32 {
    let weights: u64 = all.iter().copied().map(u64::from).sum();
    let weights = weights.max(u64::from(mine));
    if weights == 0 {
        return total;
    }
    let share = u64::from(total) * u64::from(mine) / weights;
    u32::try_from(share)
        .unwrap_or(u32::MAX)
        .max(floor)
        .min(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doppel::knowledge::{KnownFact, Probe, ProbeStatus};
    use crate::doppel::ledger::LedgerLimits;
    use crate::doppel::model::{DoppelOp, DoppelOps, RunRecord};
    use crate::doppel::origin::Origin;

    const T0: u64 = 400 * DAY_MS;

    fn worked(turns: &[(u64, u32)]) -> Ledger {
        let mut l = Ledger::default();
        for (hours_ago, n) in turns {
            for _ in 0..*n {
                l.activity.record_turn(T0 - hours_ago * HOUR_MS);
            }
        }
        l
    }

    #[test]
    fn a_recent_turn_or_a_busy_stretch_makes_a_project_active() {
        assert_eq!(Ledger::default().tempo(T0), Tempo::Quiet);
        assert_eq!(worked(&[(2, 1)]).tempo(T0), Tempo::Active);
        assert_eq!(worked(&[(40, 1)]).tempo(T0), Tempo::Quiet);
        // Busy on Friday, looked at on Sunday: still active.
        assert_eq!(worked(&[(50, 8)]).tempo(T0), Tempo::Active);
        // Busy two weeks ago: not.
        assert_eq!(worked(&[(14 * 24, 30)]).tempo(T0), Tempo::Quiet);
    }

    /// A deploy target the files name, as a study notes it.
    fn fly_target() -> crate::doppel::understanding::EntryDraft {
        use crate::doppel::understanding::{Cite, EntryDraft, Part, parse_slot};
        EntryDraft {
            slot: parse_slot("deploy.targets").unwrap(),
            text: "Runs on Fly.io as shop-web".into(),
            absent: false,
            cites: vec![Cite::File {
                path: "fly.toml".into(),
                line: 1,
                quote: "app = \"shop-web\"".into(),
                blob: "b1".into(),
            }],
            part: Some(Part {
                provider: "fly".into(),
                name: "shop-web".into(),
                ..Part::default()
            }),
        }
    }

    #[test]
    fn tempo_reads_the_model_after_the_overview_and_facts_before() {
        // Before the overview a deploy fact sets the cadence.
        let mut l = worked(&[(200, 3)]);
        l.knowledge
            .learn(
                "f1".into(),
                "deploy",
                "On Fly.io",
                Origin::ModelFromProject,
                T0,
            )
            .unwrap();
        assert_eq!(l.tempo(T0), Tempo::Production);
        // After it only the model counts: no target, quiet.
        l.understanding.overview.shown_ms = T0 - DAY_MS;
        assert_eq!(l.tempo(T0), Tempo::Quiet);
        l.understanding
            .add(fly_target(), Origin::ModelFromProject, T0)
            .unwrap();
        assert_eq!(l.tempo(T0), Tempo::Production);
        // A target in a model not shown yet is not read.
        let mut reading = worked(&[(200, 3)]);
        reading
            .understanding
            .add(fly_target(), Origin::ModelFromProject, T0)
            .unwrap();
        assert_eq!(reading.tempo(T0), Tempo::Quiet);
    }

    #[test]
    fn files_say_deployed_comes_from_the_model() {
        let mut l = Ledger::default();
        l.understanding.overview.shown_ms = T0;
        // A fact the old way says so; the model does not.
        l.knowledge
            .learn(
                "f1".into(),
                "url",
                "https://shop.example",
                Origin::ModelFromProject,
                T0,
            )
            .unwrap();
        assert!(!l.files_say_deployed());
        // A target read in outside text is not the files' word.
        let mut outside = l.clone();
        outside
            .understanding
            .add(fly_target(), Origin::ModelFromOutsideText, T0)
            .unwrap();
        assert!(!outside.files_say_deployed());
        // Nor is one nobody recorded the origin of.
        let mut unknown = l.clone();
        unknown
            .understanding
            .add(fly_target(), Origin::Unknown, T0)
            .unwrap();
        assert!(!unknown.files_say_deployed());
        // One the files show is.
        l.understanding
            .add(fly_target(), Origin::ObservedByCode, T0)
            .unwrap();
        assert!(l.files_say_deployed());
    }

    #[test]
    fn a_quiet_project_is_production_once_doppel_knows_it_is_deployed() {
        let mut l = worked(&[(200, 3)]);
        assert_eq!(l.tempo(T0), Tempo::Quiet);
        l.knowledge.facts.push(KnownFact {
            topic: "note".into(),
            ..KnownFact::default()
        });
        assert_eq!(l.tempo(T0), Tempo::Quiet, "a mere note is not a deployment");
        l.knowledge.facts.push(KnownFact {
            topic: "deploy".into(),
            origin: Origin::ModelFromProject,
            ..KnownFact::default()
        });
        assert_eq!(l.tempo(T0), Tempo::Production);

        let mut probed = Ledger::default();
        probed.knowledge.probes.push(Probe {
            status: ProbeStatus::Proposed,
            ..Probe::default()
        });
        assert_eq!(probed.tempo(T0), Tempo::Quiet);
        probed.knowledge.probes[0].status = ProbeStatus::Allowed;
        assert_eq!(probed.tempo(T0), Tempo::Production);
    }

    #[test]
    fn a_deploy_fact_from_outside_text_keeps_a_quiet_project_quiet() {
        let mut l = worked(&[(200, 3)]);
        let id = l.knowledge.learn(
            "f1".into(),
            "deploy",
            "Deployed to Fly.io as shop-web",
            Origin::ModelFromOutsideText,
            T0,
        );
        assert!(id.is_some());
        assert_eq!(l.tempo(T0), Tempo::Quiet);
        // The scout's `know` op is stored the same way.
        let ops = DoppelOps {
            ops: vec![DoppelOp {
                op: "know".into(),
                kind: Some("url".into()),
                note: Some("Runs at https://shop.example".into()),
                ..DoppelOp::default()
            }],
            ..DoppelOps::default()
        };
        let limits = LedgerLimits {
            outside_input: true,
            ..LedgerLimits::default()
        };
        assert_eq!(l.apply_ops(&ops, limits, T0).knowledge, 1);
        assert_eq!(l.tempo(T0), Tempo::Quiet);
    }

    #[test]
    fn a_deploy_fact_from_the_project_means_production() {
        for origin in [
            Origin::ModelFromProject,
            Origin::ObservedByCode,
            Origin::DeveloperTyped,
        ] {
            let mut l = worked(&[(200, 3)]);
            l.knowledge
                .learn("f1".into(), "deploy", "Deployed to Fly.io", origin, T0);
            assert_eq!(l.tempo(T0), Tempo::Production, "{origin:?}");
        }
        // One stored before origins were recorded may come from outside
        // text (a look could read issues then): it counts once the project
        // says it again, as the next study does.
        let mut l = worked(&[(200, 3)]);
        l.knowledge.learn(
            "f1".into(),
            "deploy",
            "Deployed to Fly.io",
            Origin::Unknown,
            T0,
        );
        assert_eq!(l.tempo(T0), Tempo::Quiet);
        l.knowledge.learn(
            "f2".into(),
            "deploy",
            "Deployed to Fly.io",
            Origin::ModelFromProject,
            T0,
        );
        assert_eq!(l.tempo(T0), Tempo::Production);
        // The same fact said again by the project lifts one read outside.
        let mut l = worked(&[(200, 3)]);
        let outside = Origin::ModelFromOutsideText;
        l.knowledge
            .learn("f1".into(), "deploy", "On Fly.io", outside, T0);
        l.knowledge.learn(
            "f2".into(),
            "deploy",
            "On Fly.io",
            Origin::ModelFromProject,
            T0,
        );
        assert_eq!(l.tempo(T0), Tempo::Production);
    }

    #[test]
    fn activity_history_is_bounded_and_counted_by_window() {
        let mut a = Activity::default();
        for day in 0..40 {
            a.record_turn(T0 + day * DAY_MS);
        }
        assert_eq!(a.turns_by_day.len() as u64, KEEP_DAYS);
        let now = T0 + 39 * DAY_MS;
        assert_eq!(a.turns_since(now, 1), 1);
        assert_eq!(a.turns_since(now, 7), 7);
        assert_eq!(a.last_turn_ms, now);
    }

    #[test]
    fn elective_gap_by_cadence() {
        assert!(Tempo::Active.look_gap_ms() < Tempo::Production.look_gap_ms());
        assert!(Tempo::Production.look_gap_ms() < Tempo::Quiet.look_gap_ms());
        assert_eq!(Tempo::Active.elective_gap_ms(), 4 * HOUR_MS);
        assert_eq!(Tempo::Production.elective_gap_ms(), 12 * HOUR_MS);
        assert_eq!(Tempo::Quiet.elective_gap_ms(), 24 * HOUR_MS);
    }

    fn deployed(environment: &str, at_ms: u64) -> crate::doppel::situation::ObservedDeployment {
        crate::doppel::situation::ObservedDeployment {
            environment: environment.into(),
            state: "success".into(),
            at_ms,
        }
    }

    #[test]
    fn production_from_observed_deployment() {
        let mut l = worked(&[(200, 3)]);
        assert_eq!(l.tempo(T0), Tempo::Quiet);
        assert!(
            l.situation
                .observe_deployments(&[deployed("production", T0 - DAY_MS)], T0)
        );
        assert_eq!(l.tempo(T0), Tempo::Production);
        // A deployment counts for 30 days, then the project is quiet again.
        assert_eq!(l.tempo(T0 + 31 * DAY_MS), Tempo::Quiet);
        // The owner said nobody uses it: it no longer runs for others.
        l.situation
            .set_support("service:production", false, Origin::DeveloperClick, T0);
        assert_eq!(l.tempo(T0), Tempo::Quiet);
        // A preview deployment never counts.
        let mut preview = worked(&[(200, 3)]);
        preview
            .situation
            .observe_deployments(&[deployed("pr-41-preview", T0 - DAY_MS)], T0);
        assert_eq!(preview.tempo(T0), Tempo::Quiet);
    }

    #[test]
    fn knowledge_fact_sets_cadence_only() {
        let plain = worked(&[(200, 3)]);
        let mut l = plain.clone();
        l.knowledge.learn(
            "f1".into(),
            "deploy",
            "Deployed to Fly.io as shop-web",
            Origin::ModelFromProject,
            T0,
        );
        assert_eq!(l.tempo(T0), Tempo::Production);
        assert!(!l.situation.operated(T0));
        assert!(l.situation.commitments.is_empty());
        assert_eq!(l.budget_weight(T0), plain.budget_weight(T0));
    }

    #[test]
    fn outside_text_knowledge_does_not_set_cadence() {
        let mut l = worked(&[(200, 3)]);
        for (i, topic) in ["deploy", "url", "environment", "service"]
            .into_iter()
            .enumerate()
        {
            l.knowledge.learn(
                format!("f{i}"),
                topic,
                &format!("{topic} read in an issue"),
                Origin::ModelFromOutsideText,
                T0,
            );
        }
        assert_eq!(l.knowledge.facts.len(), 4);
        assert_eq!(l.tempo(T0), Tempo::Quiet);
        assert!(l.situation.commitments.is_empty());
        assert_eq!(l.budget_weight(T0), 1);
    }

    #[test]
    fn active_from_commit_outside_raum() {
        let mut l = Ledger::default();
        l.situation.inventory.newest_commit_ms = T0 - 2 * HOUR_MS;
        assert_eq!(l.tempo(T0), Tempo::Active);
        let mut session = Ledger::default();
        session.situation.inventory.newest_session_ms = T0 - 30 * HOUR_MS;
        assert_eq!(session.tempo(T0), Tempo::Active);
        // Older than a day and a half: no longer active.
        assert_eq!(l.tempo(T0 + 2 * DAY_MS), Tempo::Quiet);
    }

    #[test]
    fn allowed_probe_still_means_production() {
        let mut l = worked(&[(200, 3)]);
        l.knowledge.probes.push(Probe {
            status: ProbeStatus::Proposed,
            ..Probe::default()
        });
        assert_eq!(l.tempo(T0), Tempo::Quiet);
        l.knowledge.probes[0].status = ProbeStatus::Allowed;
        assert_eq!(l.tempo(T0), Tempo::Production);
        // Paused because it reads logs, it is still the developer's yes.
        l.knowledge.probes[0].paused = Some("reads log lines".into());
        assert_eq!(l.tempo(T0), Tempo::Production);
        // Production is cadence only: nothing counts, no extra weight.
        assert!(!l.situation.operated(T0));
        assert_eq!(l.budget_weight(T0), 1);
    }

    #[test]
    fn weight_follows_the_situation_not_the_cadence() {
        use crate::doppel::situation::{FocusEvidence, FocusSource};
        let mut l = worked(&[(2, 1)]);
        assert_eq!(l.tempo(T0), Tempo::Active);
        assert_eq!(l.budget_weight(T0), 2, "1, plus 1 while worked on");
        l.situation.set_owner_focus(
            "ship the installer",
            None,
            None,
            Origin::DeveloperTyped,
            FocusEvidence::default(),
            T0,
        );
        assert_eq!(
            l.situation.focus.as_ref().map(|f| f.set_by),
            Some(FocusSource::Owner)
        );
        assert_eq!(l.budget_weight(T0), 5);
        l.situation
            .observe_deployments(&[deployed("production", T0 - DAY_MS)], T0);
        assert_eq!(l.budget_weight(T0), 7);
    }

    /// Turns and runs recorded while the clock ran a month ahead: once the
    /// clock is back, they count as now — a day of activity and of budget,
    /// not a month.
    #[test]
    fn a_clock_that_ran_ahead_does_not_keep_the_project_active() {
        let ahead = T0 + 30 * DAY_MS;
        let mut l = Ledger::default();
        for _ in 0..10 {
            l.activity.record_turn(ahead);
        }
        l.record_run(RunRecord {
            at_ms: ahead,
            ..RunRecord::default()
        });
        // The clock is set back: the next tick brings it all to now.
        assert!(l.tick(T0));
        assert_eq!(l.activity.last_turn_ms, T0);
        assert_eq!(l.activity.turns_since(T0, 1), 10);
        assert_eq!(l.runs[0].at_ms, T0);
        assert!(!l.tick(T0), "nothing left to clamp");
        // Once those turns leave the last days, the project is no longer
        // active (instead of for a month), and the run no longer counts
        // against the day's budget.
        let later = T0 + 5 * DAY_MS;
        assert_eq!(l.tempo(later), Tempo::Quiet);
        assert_eq!(l.runs_since(later - DAY_MS), 0);

        // A new turn after the clock came back also clamps what is stored.
        let mut a = Activity::default();
        a.record_turn(ahead);
        a.record_turn(T0);
        assert_eq!(a.last_turn_ms, T0);
        assert!(a.turns_by_day.keys().all(|day| *day <= T0 / DAY_MS));
    }

    #[test]
    fn budget_share_by_weight() {
        // Ported from the split by tempo (6/2/1): weights now come from the
        // situation, 1 to 7.
        let all = [7, 3, 1, 1];
        assert_eq!(budget_share(48, 7, &all, 2), 28);
        assert_eq!(budget_share(48, 3, &all, 2), 12);
        assert_eq!(budget_share(48, 1, &all, 2), 4);
        assert_eq!(budget_share(40, 7, &[7], 2), 40);
    }

    #[test]
    fn budget_share_floor_and_total() {
        let all = [7, 3, 1, 1];
        assert_eq!(budget_share(10, 1, &all, 2), 2, "the floor");
        // A huge hand-edited cap does not overflow.
        assert_eq!(budget_share(u32::MAX, 7, &[7], 2), u32::MAX);
        // Missing from the list, or a floor above the cap: never more than
        // the whole budget.
        assert_eq!(budget_share(40, 7, &[1], 2), 40);
        assert_eq!(budget_share(1, 1, &all, 3), 1);
        // No weight anywhere: the whole budget.
        assert_eq!(budget_share(40, 0, &[], 2), 40);
    }

    #[test]
    fn pace_follows_what_is_left_of_the_budget() {
        assert_eq!(Pace::from_left(1.0), Pace::Full);
        assert_eq!(Pace::from_left(0.51), Pace::Full);
        assert_eq!(Pace::from_left(0.5), Pace::Saving);
        assert_eq!(Pace::from_left(0.21), Pace::Saving);
        assert_eq!(Pace::from_left(0.2), Pace::Low);
        assert_eq!(Pace::from_left(0.01), Pace::Low);
        assert_eq!(Pace::from_left(0.0), Pace::Spent);
        assert_eq!(Pace::from_left(-0.3), Pace::Spent);
        // What can wait goes first, routine work next; the watches slow down.
        assert!(Pace::Full.optional() && Pace::Full.routine());
        assert!(!Pace::Saving.optional() && Pace::Saving.routine());
        assert!(!Pace::Low.optional() && !Pace::Low.routine());
        assert!(Pace::Full.heartbeat_factor() < Pace::Saving.heartbeat_factor());
        assert!(Pace::Saving.heartbeat_factor() < Pace::Low.heartbeat_factor());
        // Two budgets: the tighter one decides.
        assert_eq!(Pace::Full.slower(Pace::Low), Pace::Low);
        assert_eq!(Pace::Spent.slower(Pace::Saving), Pace::Spent);
    }
}
