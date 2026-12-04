//! How hard doppel works on a project follows how the project is being
//! worked on. There are no fixed timers: a project's **tempo** is read from
//! what doppel already sees, and everything else — how often the watches are
//! polled, which of them run, how often it speaks, how much of the daily
//! budget the project gets, how many dependencies it researches — follows.
//!
//! | Tempo        | When                                         | What doppel does |
//! |--------------|----------------------------------------------|------------------|
//! | `Active`     | sessions ran in the last day or so           | everything, at turn boundaries |
//! | `Production` | quiet, but known to be deployed              | operates: probes, deployments, issues, security, dependency drift; slow research; speaks in batches |
//! | `Quiet`      | quiet and not known to be deployed           | security alerts and pull requests waiting on the user, rarely |

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::model::Ledger;

const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;
/// Days of activity history kept.
const KEEP_DAYS: u64 = 21;
/// A session turn this recent makes a project active.
const ACTIVE_WITHIN_MS: u64 = 36 * HOUR_MS;
/// …or this many turns over the last three days (a weekend gap must not
/// demote a project that was busy on Friday).
const ACTIVE_TURNS_3D: u32 = 6;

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
    /// Does doppel know this project runs somewhere? True once it has
    /// learned a deployment fact or is allowed to probe the running system.
    /// A fact read in outside text (an issue, a web page) does not count:
    /// anyone can write one.
    pub fn is_deployed(&self) -> bool {
        self.knowledge.allowed_probes().next().is_some()
            || self.knowledge.facts.iter().any(|f| {
                f.origin.may_set_situation()
                    && matches!(
                        f.topic.as_str(),
                        "deploy" | "url" | "environment" | "service"
                    )
            })
    }

    pub fn tempo(&self, now_ms: u64) -> Tempo {
        let a = &self.activity;
        let recent =
            a.last_turn_ms > 0 && now_ms.saturating_sub(a.last_turn_ms) <= ACTIVE_WITHIN_MS;
        // Four day buckets cover "the last three days" whatever the time of day.
        if recent || a.turns_since(now_ms, 4) >= ACTIVE_TURNS_3D {
            Tempo::Active
        } else if self.is_deployed() {
            Tempo::Production
        } else {
            Tempo::Quiet
        }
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

    /// Share of the daily budget, relative to the other projects.
    pub fn weight(self) -> u32 {
        match self {
            Self::Active => 6,
            Self::Production => 2,
            Self::Quiet => 1,
        }
    }

    /// Dependencies researched per heartbeat.
    pub fn scout_batch(self) -> usize {
        match self {
            Self::Active => 2,
            Self::Production => 1,
            Self::Quiet => 0,
        }
    }

    /// How long before the same dependency is researched again.
    pub fn scout_cooldown_ms(self) -> u64 {
        match self {
            Self::Active => 10 * DAY_MS,
            Self::Production | Self::Quiet => 30 * DAY_MS,
        }
    }

    /// Whether `watch` runs at this tempo. A quiet project that is not
    /// deployed is only watched for what cannot wait: vulnerabilities and
    /// people waiting on the user.
    pub fn runs(self, watch: &str) -> bool {
        use crate::doppel as d;
        match self {
            Self::Active => true,
            Self::Production => watch != d::WATCH_IDEAS,
            Self::Quiet => matches!(watch, d::WATCH_SECURITY_ALERTS | d::WATCH_PULL_REQUESTS),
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

/// Split a daily budget between projects by tempo. Every project keeps at
/// least `floor` so a quiet one can still raise a security alert, and none
/// more than `total` (`all` should hold `mine`; when it does not, the share
/// still stays within the budget). Computed wide: `total` comes from a
/// hand-editable config.
pub fn budget_share(total: u32, mine: Tempo, all: &[Tempo], floor: u32) -> u32 {
    let weights: u64 = all.iter().map(|t| u64::from(t.weight())).sum();
    let weights = weights.max(u64::from(mine.weight()));
    if weights == 0 {
        return total;
    }
    let share = u64::from(total) * u64::from(mine.weight()) / weights;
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
    fn a_deploy_fact_from_the_project_or_before_origins_still_means_production() {
        for origin in [
            Origin::Unknown,
            Origin::ModelFromProject,
            Origin::ObservedByCode,
            Origin::DeveloperTyped,
        ] {
            let mut l = worked(&[(200, 3)]);
            l.knowledge
                .learn("f1".into(), "deploy", "Deployed to Fly.io", origin, T0);
            assert_eq!(l.tempo(T0), Tempo::Production, "{origin:?}");
        }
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
    fn effort_follows_tempo() {
        assert!(Tempo::Active.look_gap_ms() < Tempo::Production.look_gap_ms());
        assert!(Tempo::Production.look_gap_ms() < Tempo::Quiet.look_gap_ms());
        assert_eq!(Tempo::Quiet.scout_batch(), 0);
        assert!(Tempo::Active.runs("ideas") && Tempo::Active.runs("issues"));
        assert!(Tempo::Production.runs("operations") && Tempo::Production.runs("dependencies"));
        assert!(!Tempo::Production.runs("ideas"));
        assert!(Tempo::Quiet.runs("security_alerts") && Tempo::Quiet.runs("pull_requests"));
        assert!(!Tempo::Quiet.runs("ci") && !Tempo::Quiet.runs("dependencies"));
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
    fn the_daily_budget_is_split_by_tempo_with_a_floor() {
        let all = [Tempo::Active, Tempo::Production, Tempo::Quiet, Tempo::Quiet];
        // weights 6 + 2 + 1 + 1 = 10
        assert_eq!(budget_share(40, Tempo::Active, &all, 2), 24);
        assert_eq!(budget_share(40, Tempo::Production, &all, 2), 8);
        assert_eq!(budget_share(40, Tempo::Quiet, &all, 2), 4);
        assert_eq!(budget_share(10, Tempo::Quiet, &all, 2), 2, "the floor");
        assert_eq!(budget_share(40, Tempo::Active, &[Tempo::Active], 2), 40);
        // A huge hand-edited cap does not overflow.
        assert_eq!(
            budget_share(u32::MAX, Tempo::Active, &[Tempo::Active], 2),
            u32::MAX
        );
        // Missing from the list, or a floor above the cap: never more than
        // the whole budget.
        assert_eq!(budget_share(40, Tempo::Active, &[Tempo::Quiet], 2), 40);
        assert_eq!(budget_share(1, Tempo::Quiet, &all, 3), 1);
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
