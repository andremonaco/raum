//! Selection (C4): what doppel works on when nothing new happened, picked
//! by code from the project's situation and its duties, never by a model.
//!
//! One ranking across five rungs, in this order: work the developer
//! accepted that is due ([`Rung::Due`]), a commitment about to be missed,
//! someone waiting (demand), what the developer is working toward (focus),
//! then upkeep. Duties arrive as [`Candidate`]s, the one selector input type
//! every duty kind adapts to; looks come from the situation and the watch
//! facts ([`Signal`]). An empty ranking is the right answer when there is
//! nothing to go on. Reasons are made by code from fixed templates out of
//! fact keys, dates and numbers only: no summary or detail a watch wrote,
//! which can hold titles anyone wrote.
//!
//! Everything here is pure: no I/O and no clock.

use std::cmp::Reverse;

use super::model::{Ledger, WorkKind};
use super::situation::{
    Action, Commitment, CommitmentKind, DAY_MS, FocusSource, HOUR_MS, RELEASE_ID, Rung, Selection,
    Situation, Support, clean_label, day_label,
};
use super::tempo::Pace;
use super::{
    WATCH_AUDIT, WATCH_CI, WATCH_DEPENDABOT_PRS, WATCH_DEPLOYMENTS, WATCH_ISSUES, WATCH_OPERATIONS,
    WATCH_PULL_REQUESTS, WATCH_SECURITY_ALERTS,
};

/// A candidate due this soon ranks as due work, whatever its home rung.
pub const DUE_SOON_MS: u64 = 24 * HOUR_MS;
/// A signal a look was shown or picked for is not picked again for a week.
const SIGNAL_COOLDOWN_MS: u64 = 7 * DAY_MS;
/// A promise this close to its date is looked at.
const PROMISE_SOON_MS: u64 = 3 * DAY_MS;
/// A promise or a guess is not picked twice in a day.
const DAILY_COOLDOWN_MS: u64 = DAY_MS;

/// One live duty that wants a model step. Every duty-backed entry of the
/// ranking arrives as one of these; the duty side builds it
/// (`Duty::candidate`) and never sets [`Rung::Due`] itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The duty's id: kept for dispatch, never rewritten.
    pub duty_id: String,
    /// The kind's home rung: `Commitment`, `Demand`, `Focus` or `Upkeep`.
    pub rung: Rung,
    pub kind: WorkKind,
    /// Code-made, in the user's voice ("issue #12 has waited for an answer
    /// since 2 Dec").
    pub reason: String,
    /// The same in the prompt's voice ("… the developer's answer …").
    pub because: String,
    /// The duty's due date (from a promise, `Situation::due_for`).
    pub due_ms: Option<u64>,
    /// When the duty was opened.
    pub since_ms: u64,
}

/// What a watch fact says, for ranking. Declaration order is severity, most
/// severe first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SignalKind {
    DeploymentFailing,
    ProbeChanged,
    SecurityAlert,
    CiFailing,
    ReviewWaiting,
    ChangesRequested,
    AuditFinding,
    DependabotOpen,
    IssuesOpen,
}

/// A watch fact as selection sees it: its key, a date and a code-made label,
/// never its summary or detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signal {
    /// The fact key, e.g. `pull_requests:review:41`.
    pub key: String,
    pub kind: SignalKind,
    pub since_ms: u64,
    /// `since_ms` came from the source, not from when doppel first saw it.
    pub dated_by_source: bool,
    pub digest: String,
    /// `#41`, `` `deploy.yml` ``, `` `production` ``, or empty.
    pub label: String,
}

impl Signal {
    /// The subject a look at this fact is picked and cooled down under: a
    /// changed fact is new demand.
    pub fn subject(&self) -> String {
        format!("{}#{}", self.key, self.digest)
    }
}

/// Everything [`rank_work`] looks at for one project.
#[derive(Debug, Clone, Copy)]
pub struct SelectInput<'a> {
    pub now_ms: u64,
    pub utc_offset_minutes: i32,
    pub duties: &'a [Candidate],
    /// Every live duty's subject (`issue:12`), with or without a candidate:
    /// a promise about one of them leaves the date to that duty.
    pub live_duty_subjects: &'a [String],
    pub situation: &'a Situation,
    pub signals: &'a [Signal],
    /// How long an owner's focus waits between two looks
    /// (`Tempo::elective_gap_ms`).
    pub owner_focus_gap_ms: u64,
}

/// Ranking order inside [`rank_work`]: rung, a date (`u64::MAX` = none),
/// duty before look, severity, age, then an id; the reason last so equal
/// keys never depend on input order.
type RankKey = (Rung, u64, u8, u8, u64, String, String);

/// Everything worth doing in one project, best first, at most one entry per
/// subject. Empty means nothing to go on ("focus unknown"). The result does
/// not depend on the order of the inputs.
pub fn rank_work(input: &SelectInput<'_>) -> Vec<Selection> {
    let now = input.now_ms;
    let situation = input.situation;
    let day = |ms: u64| day_label(ms, now, input.utc_offset_minutes);
    let picked_within = |subject: &str, gap: u64| {
        situation
            .picked
            .get(subject)
            .is_some_and(|at| now.saturating_sub(*at) < gap)
    };
    let focus = situation.live_focus(now);
    let guessed_focus = focus.is_some_and(|f| f.set_by == FocusSource::Drafted);
    let mut entries: Vec<(RankKey, Selection)> = Vec::new();

    for c in input.duties {
        let due_soon = c
            .due_ms
            .is_some_and(|due| due <= now.saturating_add(DUE_SOON_MS));
        let rung = if due_soon { Rung::Due } else { c.rung };
        let (reason, because) = if rung == Rung::Due {
            let due = c.due_ms.map(|d| format!("; it is due {}", day(d)));
            let due = due.unwrap_or_default();
            (format!("{}{due}", c.reason), format!("{}{due}", c.because))
        } else {
            (c.reason.clone(), c.because.clone())
        };
        let date = match rung {
            Rung::Due | Rung::Commitment => c.due_ms.unwrap_or(u64::MAX),
            Rung::Demand | Rung::Focus | Rung::Upkeep => 0,
        };
        let selection = Selection {
            rung,
            kind: c.kind,
            action: Action::DutyStep {
                duty_id: c.duty_id.clone(),
            },
            subject: format!("duty:{}", c.duty_id),
            evidence_at_ms: c.due_ms.unwrap_or(c.since_ms),
            guess: rung == Rung::Focus && guessed_focus,
            reason,
            because,
        };
        let key = (
            rung,
            date,
            0,
            0,
            c.since_ms,
            c.duty_id.clone(),
            selection.reason.clone(),
        );
        entries.push((key, selection));
    }

    // Promises about to be missed that no duty carries.
    for promise in situation
        .counting(now)
        .filter(|c| c.kind == CommitmentKind::Promise)
    {
        let Some(due) = promise.due_ms else {
            continue;
        };
        let covered = promise
            .about
            .as_ref()
            .is_some_and(|about| input.live_duty_subjects.contains(about));
        if covered
            || due.saturating_sub(now) > PROMISE_SOON_MS
            || picked_within(&promise.id, DAILY_COOLDOWN_MS)
        {
            continue;
        }
        let selection = Selection {
            rung: Rung::Commitment,
            kind: WorkKind::Evolve,
            action: Action::Look,
            subject: promise.id.clone(),
            reason: format!(
                "you said you would deliver “{}” by {}",
                promise.subject,
                day(due)
            ),
            because: format!(
                "the developer said they would deliver “{}” by {}",
                promise.subject,
                day(due)
            ),
            evidence_at_ms: due,
            guess: false,
        };
        let key = (
            Rung::Commitment,
            due,
            1,
            0,
            promise.at_ms,
            promise.id.clone(),
            selection.reason.clone(),
        );
        entries.push((key, selection));
    }

    // Signals: a commitment at risk when it touches one that counts,
    // otherwise someone or something waiting.
    let operated = situation.operated(now);
    let release_supported = situation.release_supported();
    for signal in input.signals {
        let subject = signal.subject();
        if picked_within(&subject, SIGNAL_COOLDOWN_MS) {
            continue;
        }
        let on_service = operated
            && matches!(
                signal.kind,
                SignalKind::DeploymentFailing | SignalKind::ProbeChanged | SignalKind::CiFailing
            );
        let on_release = release_supported
            && matches!(
                signal.kind,
                SignalKind::SecurityAlert
                    | SignalKind::AuditFinding
                    | SignalKind::CiFailing
                    | SignalKind::IssuesOpen
            );
        let (you, prompt) = signal_reason(signal, &day);
        let (rung, reason, because) = if on_service {
            let (you_more, prompt_more) = service_suffix(situation, now, &day);
            (Rung::Commitment, you + &you_more, prompt + &prompt_more)
        } else if on_release {
            let (you_more, prompt_more) = release_suffix(situation, &day);
            (Rung::Commitment, you + &you_more, prompt + &prompt_more)
        } else {
            (Rung::Demand, you, prompt)
        };
        let kind = match signal.kind {
            SignalKind::ReviewWaiting | SignalKind::ChangesRequested | SignalKind::IssuesOpen => {
                WorkKind::Respond
            }
            SignalKind::CiFailing if operated => WorkKind::Operate,
            SignalKind::DeploymentFailing | SignalKind::ProbeChanged => WorkKind::Operate,
            SignalKind::CiFailing
            | SignalKind::SecurityAlert
            | SignalKind::AuditFinding
            | SignalKind::DependabotOpen => WorkKind::Maintain,
        };
        let selection = Selection {
            rung,
            kind,
            action: Action::Look,
            subject,
            reason,
            because,
            evidence_at_ms: signal.since_ms,
            guess: false,
        };
        let date = if rung == Rung::Commitment {
            u64::MAX
        } else {
            0
        };
        let key = (
            rung,
            date,
            1,
            signal.kind as u8,
            signal.since_ms,
            signal.key.clone(),
            selection.subject.clone(),
        );
        entries.push((key, selection));
    }

    // The focus: what the developer is working toward.
    if let Some(focus) = focus {
        let subject = format!("focus:{}", focus.id);
        let gap = if guessed_focus {
            DAILY_COOLDOWN_MS
        } else {
            input.owner_focus_gap_ms
        };
        if !picked_within(&subject, gap) {
            let (reason, because, evidence_at_ms) = if guessed_focus {
                let typed = focus.newest_evidence_ms();
                (
                    format!(
                        "a guess from what you typed on {}: you are working toward “{}”",
                        day(typed),
                        focus.text
                    ),
                    format!(
                        "it is a guess from what the developer typed on {} that they are working toward “{}”",
                        day(typed),
                        focus.text
                    ),
                    typed,
                )
            } else {
                (
                    format!(
                        "you are working toward “{}” (you said so on {})",
                        focus.text,
                        day(focus.at_ms)
                    ),
                    format!(
                        "the developer is working toward “{}” (they said so on {})",
                        focus.text,
                        day(focus.at_ms)
                    ),
                    focus.at_ms,
                )
            };
            let selection = Selection {
                rung: Rung::Focus,
                kind: focus.kind,
                action: Action::Look,
                subject: subject.clone(),
                reason,
                because,
                evidence_at_ms,
                guess: guessed_focus,
            };
            let key = (Rung::Focus, 0, 1, 0, 0, subject, String::new());
            entries.push((key, selection));
        }
    }

    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut seen = std::collections::BTreeSet::new();
    entries
        .into_iter()
        .map(|(_, selection)| selection)
        .filter(|s| seen.insert(s.subject.clone()))
        .collect()
}

/// The best entry of [`rank_work`].
pub fn select_work(input: &SelectInput<'_>) -> Option<Selection> {
    rank_work(input).into_iter().next()
}

/// The reason of a signal in the user's voice and in the prompt's voice.
/// Built from the key's number or name and a date only.
fn signal_reason(signal: &Signal, day: &impl Fn(u64) -> String) -> (String, String) {
    let since = day(signal.since_ms);
    let label = &signal.label;
    let pull_request = if label.is_empty() {
        "a pull request".to_string()
    } else {
        format!("pull request {label}")
    };
    let both = |text: String| (text.clone(), text);
    match signal.kind {
        SignalKind::ReviewWaiting if signal.dated_by_source => (
            format!("{pull_request}, opened on {since}, waits for your review"),
            format!("{pull_request}, opened on {since}, waits for the developer's review"),
        ),
        SignalKind::ReviewWaiting => (
            format!("{pull_request} has waited for your review since at least {since}"),
            format!("{pull_request} has waited for the developer's review since at least {since}"),
        ),
        SignalKind::ChangesRequested => {
            let number = if label.is_empty() {
                String::new()
            } else {
                format!(" {label}")
            };
            (
                format!("changes were requested on your pull request{number} (seen {since})"),
                format!(
                    "changes were requested on the developer's pull request{number} (seen {since})"
                ),
            )
        }
        SignalKind::CiFailing => both(format!(
            "the {} build has failed on the default branch since {since}",
            or(label, "default")
        )),
        SignalKind::DeploymentFailing => both(format!(
            "the latest deployment to {} has failed since {since}",
            or(label, "an environment")
        )),
        SignalKind::SecurityAlert => both(format!("a security alert has been open since {since}")),
        SignalKind::AuditFinding => both(format!(
            "a dependency audit has reported a problem since {since}"
        )),
        SignalKind::DependabotOpen => both(format!("dependency updates have waited since {since}")),
        SignalKind::IssuesOpen => both(format!("issues have been open since {since}")),
        SignalKind::ProbeChanged => both(format!(
            "the running system has looked different since {since}"
        )),
    }
}

fn or<'a>(label: &'a str, fallback: &'a str) -> &'a str {
    if label.is_empty() { fallback } else { label }
}

/// "; `production` was deployed on 1 Dec": the service that makes a failure
/// a commitment at risk.
fn service_suffix(
    situation: &Situation,
    now_ms: u64,
    day: &impl Fn(u64) -> String,
) -> (String, String) {
    let newest = situation
        .commitments
        .iter()
        .filter(|c| c.operated(now_ms))
        .max_by_key(|c| (c.observed_service(), c.at_ms, Reverse(c.id.clone())));
    match newest {
        Some(c) if c.observed_service() => {
            let text = format!("; `{}` was deployed on {}", c.subject, day(c.at_ms));
            (text.clone(), text)
        }
        Some(c) => (
            format!("; you said on {} that it is live", day(said_on(c))),
            format!(
                "; the developer said on {} that it is live",
                day(said_on(c))
            ),
        ),
        None => (String::new(), String::new()),
    }
}

/// "; people rely on v2.1.0 (you said so on 2 Dec)".
fn release_suffix(situation: &Situation, day: &impl Fn(u64) -> String) -> (String, String) {
    let Some(release) = situation.commitment(RELEASE_ID) else {
        return (String::new(), String::new());
    };
    let on = day(said_on(release));
    (
        format!("; people rely on {} (you said so on {on})", release.subject),
        format!(
            "; people rely on {} (the developer said so on {on})",
            release.subject
        ),
    )
}

fn said_on(commitment: &Commitment) -> u64 {
    match commitment.support {
        Support::Unasked => commitment.at_ms,
        support => support.at_ms(),
    }
}

/// The watch facts that can make selection pick a look: built-in watches
/// only (custom watches and routines give no signal), minus sources a live
/// card covers or the user turned down ([`Ledger::source_known`]), minus
/// muted watches, minus facts an open duty follows (`followed`). An allowed
/// health check whose last run failed is a `ProbeChanged` signal. Only keys,
/// dates and digests are read, never what a fact says.
pub fn signals_from_ledger(
    ledger: &Ledger,
    muted: impl Fn(&str) -> bool,
    followed: impl Fn(&str) -> bool,
) -> Vec<Signal> {
    let mut out = Vec::new();
    for (key, state) in &ledger.facts {
        let Some((watch, rest)) = key.split_once(':') else {
            continue;
        };
        let Some((kind, label)) = classify(watch, rest) else {
            continue;
        };
        if muted(watch) || followed(key) || ledger.source_known(key) {
            continue;
        }
        let (since_ms, dated_by_source) = fact_since(state);
        out.push(Signal {
            key: key.clone(),
            kind,
            since_ms,
            dated_by_source,
            digest: state.digest.clone(),
            label,
        });
    }
    if !muted(WATCH_OPERATIONS) {
        // A paused probe's last result is stale: it no longer runs.
        for probe in ledger.knowledge.runnable_probes() {
            if probe.last_run_ms == 0 || probe.last_exit == Some(0) {
                continue;
            }
            let key = format!("{WATCH_OPERATIONS}:{}", probe.id);
            if followed(&key) || ledger.source_known(&key) {
                continue;
            }
            out.push(Signal {
                key,
                kind: SignalKind::ProbeChanged,
                since_ms: probe.last_run_ms,
                dated_by_source: false,
                digest: probe.last_digest.clone(),
                label: String::new(),
            });
        }
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

/// When a fact started, and whether the source said so. A fact stored
/// before dates were kept (`since_ms` 0) started when doppel first saw it.
fn fact_since(state: &super::model::FactState) -> (u64, bool) {
    match state.since_ms {
        0 => (state.first_seen_ms, false),
        since => (since, since != state.first_seen_ms),
    }
}

/// The signal kind and label of a built-in watch fact; `None` for anything
/// else.
fn classify(watch: &str, rest: &str) -> Option<(SignalKind, String)> {
    let number = |n: &str| {
        n.parse::<u64>()
            .ok()
            .map_or(String::new(), |n| format!("#{n}"))
    };
    let named = |name: &str| {
        let name = clean_label(name);
        if name.is_empty() {
            String::new()
        } else {
            format!("`{name}`")
        }
    };
    Some(match watch {
        WATCH_PULL_REQUESTS => match rest.split_once(':') {
            Some(("review", n)) => (SignalKind::ReviewWaiting, number(n)),
            Some(("changes", n)) => (SignalKind::ChangesRequested, number(n)),
            _ => return None,
        },
        WATCH_CI => (SignalKind::CiFailing, named(rest)),
        WATCH_DEPLOYMENTS => (SignalKind::DeploymentFailing, named(rest)),
        WATCH_SECURITY_ALERTS => (SignalKind::SecurityAlert, String::new()),
        WATCH_AUDIT => (SignalKind::AuditFinding, String::new()),
        WATCH_DEPENDABOT_PRS => (SignalKind::DependabotOpen, String::new()),
        WATCH_ISSUES => (SignalKind::IssuesOpen, String::new()),
        _ => return None,
    })
}

impl Ledger {
    /// A watch report with this source is known: a live card covers it, or
    /// the user turned down a card about it (on the ledger or in memory).
    /// The same test `apply_ops` uses before it adds a card for a source.
    pub fn source_known(&self, source: &str) -> bool {
        let names = |sources: &[String]| sources.iter().any(|s| s == source);
        self.items
            .iter()
            .any(|i| i.status.is_live() && names(&i.sources))
            || self
                .memory
                .iter()
                .any(|m| m.response.blocks_repeat() && names(&m.sources))
            || self
                .items
                .iter()
                .any(|i| i.response().blocks_repeat() && names(&i.sources))
    }
}

/// One project's ranking, for [`pick_order`].
#[derive(Debug, Clone, Copy)]
pub struct ProjectRanking<'a> {
    pub slug: &'a str,
    pub ranked: &'a [Selection],
    pub last_elective_ms: u64,
}

/// All projects' entries in one order: rung, then an owner's focus before a
/// guess, then the project that waited longest, then the slug; inside one
/// project, its own rank. Waiting longest only orders projects that each
/// have something; it is never a reason on its own.
pub fn pick_order(projects: &[ProjectRanking<'_>]) -> Vec<(String, Selection)> {
    let mut all: Vec<(PickKey<'_>, &Selection)> = projects
        .iter()
        .flat_map(|p| {
            p.ranked.iter().enumerate().map(move |(rank, s)| {
                let key = PickKey {
                    rung: s.rung,
                    guess: s.guess,
                    last_elective_ms: p.last_elective_ms,
                    slug: p.slug,
                    rank,
                };
                (key, s)
            })
        })
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all.into_iter()
        .map(|(key, s)| (key.slug.to_string(), s.clone()))
        .collect()
}

/// [`pick_order`]'s order, field by field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PickKey<'a> {
    rung: Rung,
    /// An owner's focus (`false`) before a guess.
    guess: bool,
    /// Waited longest first.
    last_elective_ms: u64,
    slug: &'a str,
    rank: usize,
}

/// Looks started by selection alone, across all projects, per 24 hours: a
/// tenth of the daily runs, at least 3, never more than the daily runs.
pub fn elective_cap(daily_run_cap: u32) -> u32 {
    (daily_run_cap / 10).max(3).min(daily_run_cap)
}

/// What [`look_allowed`] weighs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LookCheck {
    pub rung: Rung,
    pub guess: bool,
    /// Looks selection started in the last 24 hours, all projects.
    pub looks_24h: u32,
    /// [`elective_cap`].
    pub cap: u32,
    pub pace: Pace,
}

/// May selection start this look? Under the cap (due work ignores it) and
/// at a pace that allows routine work; a guess only when the budget is
/// plentiful. Duty steps have their own gate.
pub fn look_allowed(check: &LookCheck) -> bool {
    let under_cap = check.rung == Rung::Due || check.looks_24h < check.cap;
    let pace = if check.guess {
        check.pace.optional()
    } else {
        check.pace.routine()
    };
    under_cap && pace
}

/// A look picked for a guess starts nothing on its own: no research, fix or
/// probe. Any other run keeps its usual rules.
pub fn may_start_on_its_own(selection: Option<&Selection>) -> bool {
    selection.is_none_or(|s| !s.guess)
}

/// What the run is for, the `{what}` of "This run: {what}, because …".
pub fn what(selection: &Selection) -> &'static str {
    match (selection.rung, selection.kind) {
        (Rung::Due, _) => "settle work the developer accepted earlier",
        (Rung::Commitment, _) => "keep a commitment of this project",
        (Rung::Demand, WorkKind::Respond) => "help someone who is waiting",
        (Rung::Demand, WorkKind::Maintain) => "keep the project working",
        (Rung::Demand, WorkKind::Operate) => "keep what runs healthy",
        (Rung::Demand, WorkKind::Tidy | WorkKind::Evolve) => "deal with what is waiting",
        (Rung::Focus, _) => "take one step toward what the developer is working toward",
        (Rung::Upkeep, _) => "tidy what has piled up",
    }
}

/// What the run may rest on, the line under "This run: …".
pub fn basis(selection: &Selection) -> &'static str {
    match selection.rung {
        Rung::Due => {
            "You accepted this work earlier and it is due now. Settle it or say what blocks it."
        }
        Rung::Commitment => {
            "Something this project promised its users is at risk. Judge what it needs first."
        }
        Rung::Demand => {
            "Someone is waiting on the developer or the project. Judge what would unblock them."
        }
        Rung::Focus if selection.guess => {
            "This focus is a guess from what the developer typed, not something they told you. Propose at most one cheap, read-only next step, and do not ask for a fix."
        }
        Rung::Focus => {
            "This is what the developer told you they are working toward. Look for one concrete next step toward it that nobody is handling, with a pointer."
        }
        Rung::Upkeep => {
            "Nothing here is urgent. Tidy only what has clearly piled up, and say in one line what you left alone."
        }
    }
}

#[cfg(test)]
mod tests;
